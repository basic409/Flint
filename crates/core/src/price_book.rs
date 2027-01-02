use crate::PriceSnapshot;
use rust_decimal::Decimal;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PricePriority {
    /// Shared price data applies unless a user override is valid at the request time.
    Community,
    /// A user-entered rate takes precedence over any community rate in its validity window.
    UserOverride,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectivePrice {
    pub provider: String,
    pub model: String,
    pub priority: PricePriority,
    pub effective_from_ms: u64,
    pub effective_until_ms: Option<u64>,
    pub prices: PriceSnapshot,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PriceBookError {
    #[error("price book identity field must not be empty: {0}")]
    EmptyField(&'static str),
    #[error("price validity window must end after it starts")]
    InvalidWindow,
    #[error("price entries with the same provider, model, priority and start are ambiguous")]
    AmbiguousEntry,
    #[error("price must be a nonnegative decimal exact to a single token")]
    InvalidRate,
    #[error("input tier must start at a positive token count")]
    InvalidTierThreshold,
}

#[derive(Debug, Default)]
pub struct PriceBook {
    entries: Vec<EffectivePrice>,
}

/// One exact ID in the built-in text catalog. Rates are USD per million tokens.
/// A missing cache rate is unknown, even when the input rate is available.
#[derive(Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    pub provider: &'static str,
    pub model: &'static str,
    pub context_limit: Option<u32>,
    pub prices: PriceSnapshot,
}

// Input, output, cache read and cache write in USD per million text tokens.
// Keep the decimal literals intact through the snapshot. Accounting parses
// them as Decimal. Unpriced categories must remain None, even in a tier.
type Rates = (
    &'static str,
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
);

struct RateGroup {
    models: &'static [&'static str],
    context_limit: u32,
    base: Rates,
    tier: Option<(u32, Rates)>,
}

const fn group(models: &'static [&'static str], context_limit: u32, base: Rates) -> RateGroup {
    RateGroup {
        models,
        context_limit,
        base,
        tier: None,
    }
}

impl RateGroup {
    const fn tier_from(mut self, starts_at: u32, rates: Rates) -> Self {
        self.tier = Some((starts_at, rates));
        self
    }

    fn snapshot(&self) -> PriceSnapshot {
        let (input, output, read, write) = self.base;
        PriceSnapshot {
            source: "flint-reference".into(),
            version: PriceBook::catalog_version().into(),
            effective_from_ms: None,
            currency: "USD".into(),
            input_price: Some(input.into()),
            output_price: Some(output.into()),
            cache_read_price: read.map(String::from),
            cache_write_price: write.map(String::from),
            input_tier: self.tier.map(|(starts_at, (input, output, read, write))| {
                Box::new(flint_protocol::InputPriceTier {
                    starts_at,
                    input_price: Some(input.into()),
                    output_price: Some(output.into()),
                    cache_read_price: read.map(String::from),
                    cache_write_price: write.map(String::from),
                })
            }),
        }
    }
}

// Offline reference estimates. Only the exact IDs in a group share a window
// and a price schedule. Thresholds include cached input and are inclusive.
const REFERENCE_RATES: &[(&str, &[RateGroup])] = &[
    (
        "openai",
        &[
            group(
                &["gpt-4o", "gpt-4o-2024-08-06", "gpt-4o-2024-11-20"],
                128_000,
                ("2.5", "10", Some("1.25"), None),
            ),
            group(
                &["gpt-4o-mini", "gpt-4o-mini-2024-07-18"],
                128_000,
                ("0.15", "0.6", Some("0.075"), None),
            ),
            group(
                &["gpt-4.1", "gpt-4.1-2025-04-14"],
                1_047_576,
                ("2", "8", Some("0.5"), None),
            ),
            group(
                &["gpt-4.1-mini", "gpt-4.1-mini-2025-04-14"],
                1_047_576,
                ("0.4", "1.6", Some("0.1"), None),
            ),
            group(
                &["gpt-4.1-nano", "gpt-4.1-nano-2025-04-14"],
                1_047_576,
                ("0.1", "0.4", Some("0.025"), None),
            ),
            group(
                &["o3", "o3-2025-04-16"],
                200_000,
                ("2", "8", Some("0.5"), None),
            ),
            group(
                &["o3-mini", "o3-mini-2025-01-31"],
                200_000,
                ("1.1", "4.4", Some("0.55"), None),
            ),
            group(
                &["o3-pro", "o3-pro-2025-06-10"],
                200_000,
                ("20", "80", None, None),
            ),
            group(
                &["o4-mini", "o4-mini-2025-04-16"],
                200_000,
                ("1.1", "4.4", Some("0.275"), None),
            ),
            group(
                &[
                    "gpt-5",
                    "gpt-5-2025-08-07",
                    "gpt-5-codex",
                    "gpt-5.1",
                    "gpt-5.1-2025-11-13",
                    "gpt-5.1-codex",
                    "gpt-5.1-codex-max",
                ],
                400_000,
                ("1.25", "10", Some("0.125"), None),
            ),
            group(
                &["gpt-5-mini", "gpt-5-mini-2025-08-07", "gpt-5.1-codex-mini"],
                400_000,
                ("0.25", "2", Some("0.025"), None),
            ),
            group(
                &["gpt-5-nano", "gpt-5-nano-2025-08-07"],
                400_000,
                ("0.05", "0.4", Some("0.005"), None),
            ),
            group(
                &["gpt-5-pro", "gpt-5-pro-2025-10-06"],
                400_000,
                ("15", "120", None, None),
            ),
            group(
                &[
                    "gpt-5.2",
                    "gpt-5.2-2025-12-11",
                    "gpt-5.2-codex",
                    "gpt-5.3-codex",
                ],
                400_000,
                ("1.75", "14", Some("0.175"), None),
            ),
            group(
                &["gpt-5.2-pro", "gpt-5.2-pro-2025-12-11"],
                400_000,
                ("21", "168", None, None),
            ),
            group(
                &["gpt-5.4", "gpt-5.4-2026-03-05"],
                1_050_000,
                ("2.5", "15", Some("0.25"), None),
            )
            .tier_from(272_001, ("5", "22.5", Some("0.5"), None)),
            group(
                &["gpt-5.4-mini"],
                400_000,
                ("0.75", "4.5", Some("0.075"), None),
            ),
            group(
                &["gpt-5.4-nano"],
                400_000,
                ("0.2", "1.25", Some("0.02"), None),
            ),
            group(&["gpt-5.4-pro"], 1_050_000, ("30", "180", None, None))
                .tier_from(272_001, ("60", "270", None, None)),
            group(&["gpt-5.5"], 1_050_000, ("5", "30", Some("0.5"), None))
                .tier_from(272_001, ("10", "45", Some("1"), None)),
            group(&["gpt-5.6-sol"], 400_000, ("5", "30", Some("0.5"), None)),
            group(
                &["gpt-6-luna"],
                1_000_000,
                ("0.1", "0.5", Some("0.01"), None),
            ),
            group(
                &["gpt-6.1-terra"],
                1_000_000,
                ("1", "5", Some("0.05"), None),
            ),
            group(
                &["gpt-6.1-sol", "gpt-6.2-sol"],
                1_000_000,
                ("2", "10", Some("0.1"), None),
            ),
            group(&["gpt-6-astra"], 1_000_000, ("10", "50", Some("1"), None)),
            group(
                &["gpt-6.2-astra", "gpt-6.3-astra"],
                1_000_000,
                ("8", "40", Some("0.4"), None),
            ),
        ],
    ),
    // Anthropic cache writes use the five-minute rate. Sonnet 4/4.5
    // can exceed the default window when extended context is enabled.
    (
        "anthropic",
        &[
            group(
                &[
                    "claude-sonnet-4",
                    "claude-sonnet-4-20250514",
                    "claude-sonnet-4-5",
                    "claude-sonnet-4-5-20250929",
                ],
                200_000,
                ("3", "15", Some("0.3"), Some("3.75")),
            )
            .tier_from(200_001, ("6", "22.5", Some("0.6"), Some("7.5"))),
            group(
                &["claude-sonnet-4-6"],
                1_000_000,
                ("3", "15", Some("0.3"), Some("3.75")),
            ),
            group(
                &["claude-3-7-sonnet-20250219", "claude-3-5-sonnet-20241022"],
                200_000,
                ("3", "15", Some("0.3"), Some("3.75")),
            ),
            group(
                &["claude-opus-4-5", "claude-opus-4-5-20251101"],
                200_000,
                ("5", "25", Some("0.5"), Some("6.25")),
            ),
            group(
                &["claude-opus-4-6"],
                1_000_000,
                ("5", "25", Some("0.5"), Some("6.25")),
            ),
            group(
                &[
                    "claude-opus-4",
                    "claude-opus-4-20250514",
                    "claude-opus-4-1",
                    "claude-opus-4-1-20250805",
                ],
                200_000,
                ("15", "75", Some("1.5"), Some("18.75")),
            ),
            group(
                &["claude-haiku-4-5", "claude-haiku-4-5-20251001"],
                200_000,
                ("1", "5", Some("0.1"), Some("1.25")),
            ),
            group(
                &["claude-haiku-5-5"],
                200_000,
                ("0.1", "0.5", Some("0.01"), Some("0.125")),
            ),
            group(
                &["claude-sonnet-5-5", "claude-sonnet-5-6"],
                200_000,
                ("2", "10", Some("0.1"), Some("2.5")),
            ),
            group(
                &["claude-opus-5-5", "claude-opus-5-6"],
                200_000,
                ("4", "20", Some("0.2"), Some("5")),
            ),
            group(
                &["claude-fable-5-2"],
                200_000,
                ("8", "40", Some("0.2"), Some("10")),
            ),
        ],
    ),
    // The original V3 and R1 schedules are distinct from the rolling
    // chat/reasoner aliases. Do not infer one from the other.
    (
        "deepseek",
        &[
            group(
                &["deepseek-v3", "deepseek-v3-0324"],
                128_000,
                ("0.27", "1.10", Some("0.07"), None),
            ),
            group(
                &["deepseek-r1", "deepseek-r1-0528"],
                128_000,
                ("0.55", "2.19", Some("0.14"), None),
            ),
            group(
                &["deepseek-chat", "deepseek-reasoner", "deepseek-v3.2"],
                128_000,
                ("0.28", "0.42", Some("0.028"), None),
            ),
            group(
                &["deepseek-v4.1-flash", "deepseek-flash"],
                1_000_000,
                ("0.30", "1.20", Some("0.006"), None),
            ),
            group(
                &["deepseek-v4-pro"],
                1_000_000,
                ("1.32", "3.96", Some("0.132"), None),
            ),
        ],
    ),
    (
        "google",
        &[
            group(
                &["gemini-2.5-flash"],
                1_048_576,
                ("0.30", "2.5", Some("0.03"), None),
            ),
            group(
                &["gemini-2.5-flash-lite"],
                1_048_576,
                ("0.1", "0.4", Some("0.01"), None),
            ),
            group(
                &["gemini-2.5-pro"],
                1_048_576,
                ("1.25", "10", Some("0.125"), None),
            )
            .tier_from(200_001, ("2.5", "15", Some("0.25"), None)),
            group(
                &["gemini-3-flash", "gemini-3-flash-preview"],
                1_048_576,
                ("0.50", "3", Some("0.05"), None),
            ),
            group(
                &[
                    "gemini-3-pro",
                    "gemini-3-pro-preview",
                    "gemini-3.1-pro-preview",
                ],
                1_048_576,
                ("2", "12", Some("0.2"), None),
            )
            .tier_from(200_001, ("4", "18", Some("0.4"), None)),
            group(
                &["gemini-3.1-flash-lite", "gemini-3.1-flash-lite-preview"],
                1_048_576,
                ("0.25", "1.5", Some("0.025"), None),
            ),
            group(
                &["gemini-3.8-flash"],
                1_000_000,
                ("0.75", "3.75", Some("0.075"), None),
            ),
            group(
                &["gemini-4-hydrogen", "gemini-helium", "gemini-4-helium"],
                1_000_000,
                ("1.5", "7.5", Some("0.075"), Some("1.875")),
            ),
            group(
                &["gemini-4-neon"],
                1_000_000,
                ("3", "15", Some("0.15"), Some("3.75")),
            ),
            group(
                &["gemini-4-carbon", "gemini-4-argon"],
                1_000_000,
                ("4", "20", Some("0.2"), Some("5")),
            ),
        ],
    ),
    (
        "qwen",
        &[
            group(
                &["qwen3.5-397b"],
                1_000_000,
                ("0.60", "3.60", Some("0.06"), None),
            ),
            group(
                &["qwen3.5-plus"],
                1_000_000,
                ("0.40", "2.40", Some("0.04"), None),
            ),
            group(
                &["qwen3.5-flash"],
                1_000_000,
                ("0.10", "0.40", Some("0.01"), None),
            ),
            group(&["qwen-plus"], 128_000, ("0.4", "1.2", None, None)),
            group(&["qwen-turbo"], 128_000, ("0.05", "0.2", None, None)),
            group(&["qwen-max"], 128_000, ("1.6", "6.4", None, None)),
        ],
    ),
    (
        "zhipu",
        &[
            group(&["glm-5"], 200_000, ("1", "3.2", Some("0.2"), None)),
            group(
                &["glm-5.3-flash"],
                200_000,
                ("0.15", "0.5", Some("0.03"), None),
            ),
        ],
    ),
    (
        "moonshot",
        &[
            group(&["kimi-k3"], 256_000, ("3", "15", Some("0.3"), None)),
            group(
                &["kimi-k2.7-code", "kimi-k2.6"],
                256_000,
                ("0.95", "4", Some("0.095"), None),
            ),
        ],
    ),
    (
        "xai",
        &[
            group(
                &["grok-4.7", "grok-4.6"],
                256_000,
                ("2", "6", Some("0.5"), None),
            ),
            group(
                &["grok-4.1-fast"],
                256_000,
                ("0.2", "0.5", Some("0.05"), None),
            ),
        ],
    ),
];

fn build_catalog() -> Vec<CatalogEntry> {
    let mut entries = Vec::new();
    for &(provider, groups) in REFERENCE_RATES {
        for group in groups {
            for &model in group.models {
                entries.push(CatalogEntry {
                    provider,
                    model,
                    context_limit: Some(group.context_limit),
                    prices: group.snapshot(),
                });
            }
        }
    }
    entries.sort_unstable_by_key(|entry| entry.model);
    entries
}

fn provider_id(name: &str) -> Option<&'static str> {
    let id = match name {
        "alibaba" => "qwen",
        "zai" => "zhipu",
        "x-ai" => "xai",
        other => other,
    };
    REFERENCE_RATES
        .iter()
        .find_map(|&(provider, _)| (provider == id).then_some(provider))
}

fn split_model(key: &str) -> Option<(Option<&str>, &str)> {
    match key.split_once('/') {
        Some((provider, model)) => Some((Some(provider_id(provider)?), model)),
        None => Some((None, key)),
    }
}

impl PriceBook {
    /// Version of the built-in catalog, independent of any user overrides.
    pub const fn catalog_version() -> &'static str {
        "text-usd-2027-01"
    }

    /// Read-only catalog ordered by model ID, including dated IDs.
    pub fn catalog() -> &'static [CatalogEntry] {
        static CATALOG: std::sync::LazyLock<Vec<CatalogEntry>> =
            std::sync::LazyLock::new(build_catalog);
        &CATALOG
    }

    /// Both the vendor and any prefix in the model ID must match the listed vendor.
    pub fn catalog_entry(provider: &str, model: &str) -> Option<&'static CatalogEntry> {
        let vendor = provider.trim().to_ascii_lowercase();
        let vendor = provider_id(&vendor)?;
        Self::lookup(model).filter(|entry| entry.provider == vendor)
    }

    fn lookup(model: &str) -> Option<&'static CatalogEntry> {
        let lower = model.trim().to_ascii_lowercase();
        let (prefix, id) = split_model(&lower)?;
        let entries = Self::catalog();
        let index = entries
            .binary_search_by_key(&id, |entry| entry.model)
            .ok()?;
        let entry = &entries[index];
        prefix
            .is_none_or(|vendor| entry.provider == vendor)
            .then_some(entry)
    }

    /// Static reference rates for an exact model ID with an optional vendor prefix.
    pub fn reference(model: &str) -> Option<PriceSnapshot> {
        Self::lookup(model).map(|entry| entry.prices.clone())
    }

    /// Preserve model-based estimates for opaque local routes. If the route
    /// identifies a catalog vendor, never charge another vendor's quote.
    pub fn reference_for_provider(id: &str, name: &str, model: &str) -> Option<PriceSnapshot> {
        let vendor = [id, name]
            .into_iter()
            .find_map(|s| provider_id(&s.trim().to_ascii_lowercase()));
        Self::lookup(model)
            .filter(|entry| vendor.is_none_or(|id| entry.provider == id))
            .map(|entry| entry.prices.clone())
    }

    /// Require the same exact model and matching vendor as a price lookup.
    pub fn default_context_limit(model: &str) -> Option<u32> {
        Self::lookup(model)?.context_limit
    }

    /// Validate the entire schedule, including tiers not yet reached. Present
    /// rates must be unsigned decimal strings with at most 22 fractional digits.
    /// Missing rates are preserved. Conversion can impose a tighter scale limit.
    pub fn new(mut entries: Vec<EffectivePrice>) -> Result<Self, PriceBookError> {
        for entry in &entries {
            require_nonempty("provider", &entry.provider)?;
            require_nonempty("model", &entry.model)?;
            require_nonempty("price source", &entry.prices.source)?;
            require_nonempty("price version", &entry.prices.version)?;
            require_nonempty("currency", &entry.prices.currency)?;
            let prices = &entry.prices;
            validate_rates([
                &prices.input_price,
                &prices.output_price,
                &prices.cache_read_price,
                &prices.cache_write_price,
            ])?;
            if let Some(tier) = &prices.input_tier {
                if tier.starts_at == 0 {
                    return Err(PriceBookError::InvalidTierThreshold);
                }
                validate_rates([
                    &tier.input_price,
                    &tier.output_price,
                    &tier.cache_read_price,
                    &tier.cache_write_price,
                ])?;
            }
            if entry
                .effective_until_ms
                .is_some_and(|end| end <= entry.effective_from_ms)
            {
                return Err(PriceBookError::InvalidWindow);
            }
        }

        entries.sort_by(|left, right| {
            (
                &left.provider,
                &left.model,
                left.priority,
                left.effective_from_ms,
            )
                .cmp(&(
                    &right.provider,
                    &right.model,
                    right.priority,
                    right.effective_from_ms,
                ))
        });
        if entries.windows(2).any(|pair| {
            let left = &pair[0];
            let right = &pair[1];
            left.provider == right.provider
                && left.model == right.model
                && left.priority == right.priority
                && left.effective_from_ms == right.effective_from_ms
        }) {
            return Err(PriceBookError::AmbiguousEntry);
        }

        Ok(Self { entries })
    }

    /// Select an exact provider/model match at Unix milliseconds using half-open windows.
    pub fn select(&self, provider: &str, model: &str, at_ms: u64) -> Option<PriceSnapshot> {
        self.entries
            .iter()
            .filter(|entry| {
                entry.provider == provider
                    && entry.model == model
                    && entry.effective_from_ms <= at_ms
                    && entry.effective_until_ms.is_none_or(|end| at_ms < end)
            })
            .max_by_key(|entry| (entry.priority, entry.effective_from_ms))
            .map(|entry| {
                let mut prices = entry.prices.clone();
                prices.effective_from_ms = Some(entry.effective_from_ms);
                prices
            })
    }
}

// Accounting divides by a million before conversion. Leave six decimal places
// for that step and reject rates that would round during parsing.
fn validate_rates(rates: [&Option<String>; 4]) -> Result<(), PriceBookError> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    for rate in rates.into_iter().flatten() {
        let valid = match rate.split_once('.') {
            Some((whole, fraction)) => {
                digits(whole)
                    && digits(fraction)
                    && fraction.len() <= (Decimal::MAX_SCALE - 6) as usize
            }
            None => digits(rate),
        };
        if !valid || Decimal::from_str_exact(rate).is_err() {
            return Err(PriceBookError::InvalidRate);
        }
    }
    Ok(())
}

fn require_nonempty(field: &'static str, value: &str) -> Result<(), PriceBookError> {
    if value.trim().is_empty() {
        Err(PriceBookError::EmptyField(field))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_unique_and_every_quote_round_trips_through_the_book() -> Result<(), PriceBookError>
    {
        let rows = PriceBook::catalog();
        assert!(rows.windows(2).all(|pair| pair[0].model < pair[1].model));
        for row in rows {
            assert_eq!(row.prices.version, PriceBook::catalog_version());
            assert_eq!(
                row.context_limit,
                PriceBook::default_context_limit(row.model)
            );
            assert!(row.context_limit.is_some());
            assert_eq!(PriceBook::catalog_entry(row.provider, row.model), Some(row));
            let id = format!("{}/{}", row.provider, row.model).to_ascii_uppercase();
            assert_eq!(PriceBook::reference(&id).as_ref(), Some(&row.prices));
            let mut quote = entry(PricePriority::Community, 0, None, "base");
            quote.prices = row.prices.clone();
            PriceBook::new(vec![quote])?;
        }
        Ok(())
    }

    #[test]
    fn catalog_rejects_conflicting_vendors_and_unlisted_versions() {
        for (provider, id) in [
            ("openai", "anthropic/claude-opus-5-6"),
            ("google", "openai/gemini-4-neon"),
            ("other", "gpt-4o"),
            ("openai", "gpt-4o-2024-08-07"),
            ("openai", "gpt-4o-mini-latest"),
        ] {
            assert_eq!(PriceBook::catalog_entry(provider, id), None);
        }
        assert_eq!(PriceBook::reference("google/gpt-4o"), None);
    }

    #[test]
    fn january_2027_text_rates_and_default_windows_cover_all_reference_ids() {
        // Model, context tokens, USD per million input, output, cache read and cache write.
        // A dash means the snapshot must omit the rate, including for unpriced cache reads.
        let cache = |price: &str| (price != "-").then(|| price.to_owned());
        let cases = [
            ("gpt-4o", 128_000, "2.5", "10", "1.25", "-"),
            ("gpt-4o-2024-08-06", 128_000, "2.5", "10", "1.25", "-"),
            ("gpt-4o-2024-11-20", 128_000, "2.5", "10", "1.25", "-"),
            ("gpt-4o-mini", 128_000, "0.15", "0.6", "0.075", "-"),
            (
                "gpt-4o-mini-2024-07-18",
                128_000,
                "0.15",
                "0.6",
                "0.075",
                "-",
            ),
            ("gpt-4.1", 1_047_576, "2", "8", "0.5", "-"),
            ("gpt-4.1-2025-04-14", 1_047_576, "2", "8", "0.5", "-"),
            ("gpt-4.1-mini", 1_047_576, "0.4", "1.6", "0.1", "-"),
            (
                "gpt-4.1-mini-2025-04-14",
                1_047_576,
                "0.4",
                "1.6",
                "0.1",
                "-",
            ),
            ("gpt-4.1-nano", 1_047_576, "0.1", "0.4", "0.025", "-"),
            (
                "gpt-4.1-nano-2025-04-14",
                1_047_576,
                "0.1",
                "0.4",
                "0.025",
                "-",
            ),
            ("o3", 200_000, "2", "8", "0.5", "-"),
            ("o3-2025-04-16", 200_000, "2", "8", "0.5", "-"),
            ("o3-mini", 200_000, "1.1", "4.4", "0.55", "-"),
            ("o3-mini-2025-01-31", 200_000, "1.1", "4.4", "0.55", "-"),
            ("o3-pro", 200_000, "20", "80", "-", "-"),
            ("o3-pro-2025-06-10", 200_000, "20", "80", "-", "-"),
            ("o4-mini-2025-04-16", 200_000, "1.1", "4.4", "0.275", "-"),
            ("o4-mini", 200_000, "1.1", "4.4", "0.275", "-"),
            ("gpt-5", 400_000, "1.25", "10", "0.125", "-"),
            ("gpt-5-2025-08-07", 400_000, "1.25", "10", "0.125", "-"),
            ("gpt-5.1-2025-11-13", 400_000, "1.25", "10", "0.125", "-"),
            ("gpt-5.1-codex-max", 400_000, "1.25", "10", "0.125", "-"),
            ("gpt-5.1-codex-mini", 400_000, "0.25", "2", "0.025", "-"),
            ("gpt-5-mini-2025-08-07", 400_000, "0.25", "2", "0.025", "-"),
            (
                "gpt-5-nano-2025-08-07",
                400_000,
                "0.05",
                "0.4",
                "0.005",
                "-",
            ),
            ("gpt-5-pro", 400_000, "15", "120", "-", "-"),
            ("gpt-5-pro-2025-10-06", 400_000, "15", "120", "-", "-"),
            ("gpt-5-codex", 400_000, "1.25", "10", "0.125", "-"),
            ("gpt-5.1", 400_000, "1.25", "10", "0.125", "-"),
            ("gpt-5.1-codex", 400_000, "1.25", "10", "0.125", "-"),
            ("gpt-5-mini", 400_000, "0.25", "2", "0.025", "-"),
            ("gpt-5-nano", 400_000, "0.05", "0.4", "0.005", "-"),
            ("gpt-5.2", 400_000, "1.75", "14", "0.175", "-"),
            ("gpt-5.2-2025-12-11", 400_000, "1.75", "14", "0.175", "-"),
            ("gpt-5.2-pro", 400_000, "21", "168", "-", "-"),
            ("gpt-5.2-pro-2025-12-11", 400_000, "21", "168", "-", "-"),
            ("gpt-5.2-codex", 400_000, "1.75", "14", "0.175", "-"),
            ("gpt-5.3-codex", 400_000, "1.75", "14", "0.175", "-"),
            ("gpt-5.4", 1_050_000, "2.5", "15", "0.25", "-"),
            ("gpt-5.4-2026-03-05", 1_050_000, "2.5", "15", "0.25", "-"),
            ("gpt-5.4-mini", 400_000, "0.75", "4.5", "0.075", "-"),
            ("gpt-5.4-nano", 400_000, "0.2", "1.25", "0.02", "-"),
            ("gpt-5.4-pro", 1_050_000, "30", "180", "-", "-"),
            ("gpt-5.5", 1_050_000, "5", "30", "0.5", "-"),
            ("gpt-5.6-sol", 400_000, "5", "30", "0.5", "-"),
            ("gpt-6-luna", 1_000_000, "0.1", "0.5", "0.01", "-"),
            ("gpt-6.1-terra", 1_000_000, "1", "5", "0.05", "-"),
            ("gpt-6.1-sol", 1_000_000, "2", "10", "0.1", "-"),
            ("gpt-6.2-sol", 1_000_000, "2", "10", "0.1", "-"),
            ("gpt-6-astra", 1_000_000, "10", "50", "1", "-"),
            ("gpt-6.2-astra", 1_000_000, "8", "40", "0.4", "-"),
            ("gpt-6.3-astra", 1_000_000, "8", "40", "0.4", "-"),
            (
                "claude-sonnet-4-20250514",
                200_000,
                "3",
                "15",
                "0.3",
                "3.75",
            ),
            ("claude-sonnet-4", 200_000, "3", "15", "0.3", "3.75"),
            ("claude-opus-4", 200_000, "15", "75", "1.5", "18.75"),
            ("claude-opus-4-1", 200_000, "15", "75", "1.5", "18.75"),
            ("claude-sonnet-4-5", 200_000, "3", "15", "0.3", "3.75"),
            (
                "claude-sonnet-4-5-20250929",
                200_000,
                "3",
                "15",
                "0.3",
                "3.75",
            ),
            ("claude-sonnet-4-6", 1_000_000, "3", "15", "0.3", "3.75"),
            (
                "claude-3-7-sonnet-20250219",
                200_000,
                "3",
                "15",
                "0.3",
                "3.75",
            ),
            (
                "claude-3-5-sonnet-20241022",
                200_000,
                "3",
                "15",
                "0.3",
                "3.75",
            ),
            ("claude-opus-4-5", 200_000, "5", "25", "0.5", "6.25"),
            (
                "claude-opus-4-5-20251101",
                200_000,
                "5",
                "25",
                "0.5",
                "6.25",
            ),
            ("claude-opus-4-6", 1_000_000, "5", "25", "0.5", "6.25"),
            (
                "claude-opus-4-20250514",
                200_000,
                "15",
                "75",
                "1.5",
                "18.75",
            ),
            (
                "claude-opus-4-1-20250805",
                200_000,
                "15",
                "75",
                "1.5",
                "18.75",
            ),
            ("claude-haiku-4-5", 200_000, "1", "5", "0.1", "1.25"),
            (
                "claude-haiku-4-5-20251001",
                200_000,
                "1",
                "5",
                "0.1",
                "1.25",
            ),
            ("claude-haiku-5-5", 200_000, "0.1", "0.5", "0.01", "0.125"),
            ("claude-sonnet-5-5", 200_000, "2", "10", "0.1", "2.5"),
            ("claude-sonnet-5-6", 200_000, "2", "10", "0.1", "2.5"),
            ("claude-opus-5-5", 200_000, "4", "20", "0.2", "5"),
            ("claude-opus-5-6", 200_000, "4", "20", "0.2", "5"),
            ("claude-fable-5-2", 200_000, "8", "40", "0.2", "10"),
            ("deepseek-v3", 128_000, "0.27", "1.10", "0.07", "-"),
            ("deepseek-v3-0324", 128_000, "0.27", "1.10", "0.07", "-"),
            ("deepseek-r1", 128_000, "0.55", "2.19", "0.14", "-"),
            ("deepseek-r1-0528", 128_000, "0.55", "2.19", "0.14", "-"),
            ("deepseek-v3.2", 128_000, "0.28", "0.42", "0.028", "-"),
            ("deepseek-chat", 128_000, "0.28", "0.42", "0.028", "-"),
            ("deepseek-reasoner", 128_000, "0.28", "0.42", "0.028", "-"),
            (
                "deepseek-v4.1-flash",
                1_000_000,
                "0.30",
                "1.20",
                "0.006",
                "-",
            ),
            ("deepseek-flash", 1_000_000, "0.30", "1.20", "0.006", "-"),
            ("deepseek-v4-pro", 1_000_000, "1.32", "3.96", "0.132", "-"),
            ("gemini-2.5-flash", 1_048_576, "0.30", "2.5", "0.03", "-"),
            (
                "gemini-2.5-flash-lite",
                1_048_576,
                "0.1",
                "0.4",
                "0.01",
                "-",
            ),
            ("gemini-2.5-pro", 1_048_576, "1.25", "10", "0.125", "-"),
            ("gemini-3-flash", 1_048_576, "0.50", "3", "0.05", "-"),
            (
                "gemini-3-flash-preview",
                1_048_576,
                "0.50",
                "3",
                "0.05",
                "-",
            ),
            ("gemini-3-pro", 1_048_576, "2", "12", "0.2", "-"),
            ("gemini-3-pro-preview", 1_048_576, "2", "12", "0.2", "-"),
            ("gemini-3.1-pro-preview", 1_048_576, "2", "12", "0.2", "-"),
            (
                "gemini-3.1-flash-lite",
                1_048_576,
                "0.25",
                "1.5",
                "0.025",
                "-",
            ),
            (
                "gemini-3.1-flash-lite-preview",
                1_048_576,
                "0.25",
                "1.5",
                "0.025",
                "-",
            ),
            ("gemini-3.8-flash", 1_000_000, "0.75", "3.75", "0.075", "-"),
            (
                "gemini-4-hydrogen",
                1_000_000,
                "1.5",
                "7.5",
                "0.075",
                "1.875",
            ),
            ("gemini-helium", 1_000_000, "1.5", "7.5", "0.075", "1.875"),
            ("gemini-4-helium", 1_000_000, "1.5", "7.5", "0.075", "1.875"),
            ("gemini-4-neon", 1_000_000, "3", "15", "0.15", "3.75"),
            ("gemini-4-carbon", 1_000_000, "4", "20", "0.2", "5"),
            ("gemini-4-argon", 1_000_000, "4", "20", "0.2", "5"),
            ("qwen3.5-397b", 1_000_000, "0.60", "3.60", "0.06", "-"),
            ("qwen3.5-plus", 1_000_000, "0.40", "2.40", "0.04", "-"),
            ("qwen3.5-flash", 1_000_000, "0.10", "0.40", "0.01", "-"),
            ("qwen-plus", 128_000, "0.4", "1.2", "-", "-"),
            ("qwen-turbo", 128_000, "0.05", "0.2", "-", "-"),
            ("qwen-max", 128_000, "1.6", "6.4", "-", "-"),
            ("glm-5", 200_000, "1", "3.2", "0.2", "-"),
            ("glm-5.3-flash", 200_000, "0.15", "0.5", "0.03", "-"),
            ("kimi-k3", 256_000, "3", "15", "0.3", "-"),
            ("kimi-k2.7-code", 256_000, "0.95", "4", "0.095", "-"),
            ("kimi-k2.6", 256_000, "0.95", "4", "0.095", "-"),
            ("grok-4.7", 256_000, "2", "6", "0.5", "-"),
            ("grok-4.6", 256_000, "2", "6", "0.5", "-"),
            ("grok-4.1-fast", 256_000, "0.2", "0.5", "0.05", "-"),
        ];
        assert_eq!(PriceBook::catalog().len(), cases.len());
        for (model, window, input, output, read, write) in cases {
            let tier = match model {
                "gpt-5.4" | "gpt-5.4-2026-03-05" => Some((272_001, "5", "22.5", "0.5", "-")),
                "gpt-5.4-pro" => Some((272_001, "60", "270", "-", "-")),
                "gpt-5.5" => Some((272_001, "10", "45", "1", "-")),
                "claude-sonnet-4"
                | "claude-sonnet-4-20250514"
                | "claude-sonnet-4-5"
                | "claude-sonnet-4-5-20250929" => Some((200_001, "6", "22.5", "0.6", "7.5")),
                "gemini-2.5-pro" => Some((200_001, "2.5", "15", "0.25", "-")),
                "gemini-3-pro" | "gemini-3-pro-preview" | "gemini-3.1-pro-preview" => {
                    Some((200_001, "4", "18", "0.4", "-"))
                }
                _ => None,
            };
            let expected = PriceSnapshot {
                source: "flint-reference".into(),
                version: "text-usd-2027-01".into(),
                currency: "USD".into(),
                input_tier: tier.map(|(starts_at, input, output, read, write)| {
                    Box::new(flint_protocol::InputPriceTier {
                        starts_at,
                        input_price: Some(input.into()),
                        output_price: Some(output.into()),
                        cache_read_price: cache(read),
                        cache_write_price: cache(write),
                    })
                }),
                effective_from_ms: None,
                input_price: Some(input.into()),
                output_price: Some(output.into()),
                cache_read_price: cache(read),
                cache_write_price: cache(write),
            };
            assert_eq!(PriceBook::reference(model), Some(expected), "{model}");
            assert_eq!(
                PriceBook::default_context_limit(model),
                Some(window),
                "{model}"
            );
        }
    }

    #[test]
    fn vendor_prefixes_normalize_once_for_both_tables() {
        for (vendor, id) in [
            ("openai", "gpt-6.3-astra"),
            ("anthropic", "claude-opus-5-6"),
            ("google", "gemini-4-argon"),
            ("deepseek", "deepseek-v4.1-flash"),
            ("qwen", "qwen3.5-plus"),
            ("alibaba", "qwen3.5-flash"),
            ("zhipu", "glm-5"),
            ("zai", "glm-5.3-flash"),
            ("moonshot", "kimi-k3"),
            ("x-ai", "grok-4.7"),
            ("xai", "grok-4.6"),
        ] {
            let decorated = format!("  {vendor}/{id}  ").to_ascii_uppercase();
            assert_eq!(PriceBook::reference(&decorated), PriceBook::reference(id));
            assert_eq!(
                PriceBook::default_context_limit(&decorated),
                PriceBook::default_context_limit(id)
            );
        }
        for malformed in [
            "",
            "  ",
            "openai/",
            "other/gpt-6.3-astra",
            "openai/openai/gpt-6.3-astra",
        ] {
            assert_eq!(PriceBook::reference(malformed), None);
            assert_eq!(PriceBook::default_context_limit(malformed), None);
        }
    }

    #[test]
    fn unlisted_models_never_inherit_prices_or_windows_from_a_family() {
        for id in [
            "gpt-6",
            "gpt-6.3-custom",
            "deepseek-v4",
            "gemini-4-custom",
            "qwen3.5-custom",
            "claude-sonnet-4-5-20990101",
            "gemini-3-pro-experimental",
            "deepseek-r1-custom",
            "gpt-5.4-next",
            "google/o3",
            "openai/claude-opus-4",
            "gpt-60",
            "gpt-4.10",
            "deepseek-v40",
            "gpt-50",
            "grok-40",
            "glm-50",
            "kimi-k30",
        ] {
            assert_eq!(PriceBook::default_context_limit(id), None, "{id}");
            assert_eq!(PriceBook::reference(id), None, "{id}");
        }
    }

    #[test]
    fn references_are_exact_and_never_invent_missing_rates() {
        for (model, price) in [
            ("gpt-4o-mini", "0.15"),
            ("gpt-6.3-astra", "8"),
            ("openai/gpt-6.3-astra", "8"),
            ("gpt-6.2-sol", "2"),
            ("gpt-5.4", "2.5"),
            ("gpt-5.5", "5"),
            ("claude-sonnet-4-5", "3"),
            ("claude-sonnet-5-6", "2"),
            ("claude-opus-5-6", "4"),
            ("anthropic/claude-opus-5-6", "4"),
            ("deepseek-chat", "0.28"),
            ("deepseek-v4.1-flash", "0.30"),
            ("deepseek-v4-pro", "1.32"),
            ("deepseek/deepseek-v4-pro", "1.32"),
            ("gemini-2.5-pro", "1.25"),
            ("gemini-3.8-flash", "0.75"),
            ("gemini-4-hydrogen", "1.5"),
            ("gemini-helium", "1.5"),
            ("gemini-4-neon", "3"),
            ("gemini-4-carbon", "4"),
            ("gemini-4-argon", "4"),
            ("qwen-plus", "0.4"),
            ("qwen3.5-plus", "0.40"),
            ("glm-5", "1"),
            ("kimi-k3", "3"),
            ("grok-4.7", "2"),
        ] {
            assert_eq!(
                PriceBook::reference(model)
                    .expect("reference")
                    .input_price
                    .as_deref(),
                Some(price),
                "model={model}"
            );
        }
        assert_eq!(
            PriceBook::default_context_limit("deepseek-v4-pro"),
            Some(1_000_000)
        );
        assert_eq!(
            PriceBook::default_context_limit("openai/gpt-6.3-astra"),
            Some(1_000_000)
        );
        assert_eq!(
            PriceBook::default_context_limit("claude-opus-5-6"),
            Some(200_000)
        );
        assert_eq!(PriceBook::default_context_limit("kimi-k3"), Some(256_000));
        assert_eq!(PriceBook::default_context_limit("unknown-model"), None);
        assert!(PriceBook::reference("gpt-4o-mini-custom").is_none());
        assert!(PriceBook::reference("gemini-4-titanium").is_none());
        assert!(PriceBook::reference("claude-mythos-5-2").is_none());
        assert!(
            PriceBook::reference("qwen-plus")
                .expect("qwen")
                .cache_read_price
                .is_none()
        );
    }

    fn entry(
        priority: PricePriority,
        effective_from_ms: u64,
        effective_until_ms: Option<u64>,
        version: &str,
    ) -> EffectivePrice {
        EffectivePrice {
            provider: "provider-a".into(),
            model: "model-a".into(),
            priority,
            effective_from_ms,
            effective_until_ms,
            prices: PriceSnapshot {
                source: match priority {
                    PricePriority::Community => "community-feed".into(),
                    PricePriority::UserOverride => "user-settings".into(),
                },
                version: version.into(),
                input_tier: None,
                effective_from_ms: None,
                currency: "USD".into(),
                input_price: Some("2".into()),
                output_price: Some("4".into()),
                cache_read_price: None,
                cache_write_price: None,
            },
        }
    }

    #[test]
    fn base_and_tier_rates_must_be_exact_before_selection() {
        let mut item = entry(PricePriority::UserOverride, 0, None, "custom");
        item.prices.input_price = Some("0".into());
        item.prices.input_tier = Some(Box::new(flint_protocol::InputPriceTier {
            starts_at: 0,
            input_price: None,
            output_price: None,
            cache_read_price: Some("0.0000000000000000000001".into()),
            cache_write_price: None,
        }));
        assert_eq!(
            PriceBook::new(vec![item.clone()]).err(),
            Some(PriceBookError::InvalidTierThreshold)
        );
        item.prices.input_tier.as_mut().expect("tier").starts_at = 1;
        assert!(PriceBook::new(vec![item.clone()]).is_ok());
        for bad in [
            "",
            "-1",
            "1e3",
            "1_0",
            "0.00000000000000000000001",
            "79228162514264337593543950336",
        ] {
            let mut base = item.clone();
            base.prices.output_price = Some(bad.into());
            assert_eq!(
                PriceBook::new(vec![base]).err(),
                Some(PriceBookError::InvalidRate)
            );
            let mut tier = item.clone();
            tier.prices
                .input_tier
                .as_mut()
                .expect("tier")
                .cache_write_price = Some(bad.into());
            assert_eq!(
                PriceBook::new(vec![tier]).err(),
                Some(PriceBookError::InvalidRate)
            );
        }
    }

    #[test]
    fn input_tiers_follow_the_selected_version_and_user_override() -> Result<(), PriceBookError> {
        let mut custom = entry(PricePriority::UserOverride, 100, Some(300), "override-v1");
        custom.prices.input_tier = Some(Box::new(flint_protocol::InputPriceTier {
            starts_at: 1000,
            input_price: Some("5".into()),
            output_price: Some("8".into()),
            cache_read_price: None,
            cache_write_price: None,
        }));
        let book = PriceBook::new(vec![
            entry(PricePriority::Community, 0, None, "base"),
            custom,
        ])?;
        for (at, threshold) in [
            (99, None),
            (100, Some(1000)),
            (299, Some(1000)),
            (300, None),
        ] {
            let selected = book.select("provider-a", "model-a", at).expect("price");
            assert_eq!(selected.input_tier.map(|t| t.starts_at), threshold);
        }
        Ok(())
    }

    #[test]
    fn user_override_wins_and_selected_effective_start_is_snapshotted() -> Result<(), PriceBookError>
    {
        let book = PriceBook::new(vec![
            entry(PricePriority::Community, 200, None, "community-v2"),
            entry(PricePriority::UserOverride, 100, Some(300), "override-v1"),
        ])?;

        let selected = book
            .select("provider-a", "model-a", 250)
            .ok_or(PriceBookError::EmptyField("selection"))?;
        assert_eq!(selected.source, "user-settings");
        assert_eq!(selected.version, "override-v1");
        assert_eq!(selected.effective_from_ms, Some(100));
        Ok(())
    }

    #[test]
    fn effective_windows_are_half_open_and_latest_active_version_wins() -> Result<(), PriceBookError>
    {
        let book = PriceBook::new(vec![
            entry(PricePriority::Community, 0, Some(200), "community-v1"),
            entry(PricePriority::Community, 200, Some(300), "community-v2"),
        ])?;

        assert_eq!(
            book.select("provider-a", "model-a", 199)
                .as_ref()
                .map(|price| price.version.as_str()),
            Some("community-v1")
        );
        assert_eq!(
            book.select("provider-a", "model-a", 200)
                .as_ref()
                .map(|price| price.version.as_str()),
            Some("community-v2")
        );
        assert!(book.select("provider-a", "model-a", 300).is_none());
        assert!(book.select("provider-b", "model-a", 250).is_none());
        Ok(())
    }

    #[test]
    fn invalid_and_ambiguous_entries_are_rejected() {
        assert_eq!(
            PriceBook::new(vec![entry(PricePriority::Community, 20, Some(20), "v1")]).err(),
            Some(PriceBookError::InvalidWindow)
        );
        assert_eq!(
            PriceBook::new(vec![
                entry(PricePriority::Community, 10, None, "v1"),
                entry(PricePriority::Community, 10, Some(20), "v2"),
            ])
            .err(),
            Some(PriceBookError::AmbiguousEntry)
        );
    }
}
