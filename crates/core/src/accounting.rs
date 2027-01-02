use flint_protocol::{Confidence, CostSnapshot, Usage, UsageAmount, UsageAmounts, WireU64};
use rust_decimal::Decimal;
use std::collections::BTreeMap;
use thiserror::Error;

const TOKENS_PER_MILLION: u32 = 1_000_000;
const MAX_EXACT_SCALE: u32 = 28;

/// Price rates use source-currency units per one million billable tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriceSnapshot {
    pub input_tier: Option<Box<flint_protocol::InputPriceTier>>,
    pub source: String,
    pub version: String,
    pub effective_from_ms: Option<u64>,
    pub currency: String,
    pub input_price: Option<String>,
    pub output_price: Option<String>,
    pub cache_read_price: Option<String>,
    pub cache_write_price: Option<String>,
}

/// Exchange rate is display-currency units per source-currency unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostConversion {
    pub display_currency: String,
    pub exchange_rate: String,
    pub multiplier: String,
}

#[derive(Clone, Copy)]
struct Rates {
    input: Option<Decimal>,
    output: Option<Decimal>,
    read: Option<Decimal>,
    write: Option<Decimal>,
}

impl Rates {
    fn parse(
        input: &Option<String>,
        output: &Option<String>,
        read: &Option<String>,
        write: &Option<String>,
    ) -> Result<Self, AccountingError> {
        Ok(Self {
            input: parse_optional_price("input price", input.as_deref())?,
            output: parse_optional_price("output price", output.as_deref())?,
            read: parse_optional_price("cache read price", read.as_deref())?,
            write: parse_optional_price("cache write price", write.as_deref())?,
        })
    }

    fn tier(tier: &flint_protocol::InputPriceTier) -> Result<Self, AccountingError> {
        if tier.starts_at == 0 {
            return Err(AccountingError::NonPositiveValue("tier threshold"));
        }
        Self::parse(
            &tier.input_price,
            &tier.output_price,
            &tier.cache_read_price,
            &tier.cache_write_price,
        )
    }

    fn maximum_scale(self) -> u32 {
        [self.input, self.output, self.read, self.write]
            .into_iter()
            .flatten()
            .map(|price| price.scale())
            .max()
            .unwrap_or(0)
    }

    fn cache_saves(self) -> Result<bool, AccountingError> {
        let (Some(input), Some(read), Some(write)) = (self.input, self.read, self.write) else {
            return Ok(false);
        };
        Ok(read < input && exact_add(write, read)? < exact_add(input, input)?)
    }
}

fn quoted_rates(quote: &CostSnapshot) -> Result<Rates, AccountingError> {
    Rates::parse(
        &quote.input_price,
        &quote.output_price,
        &quote.cache_read_price,
        &quote.cache_write_price,
    )
}

/// Serial tool loops reserve one request at a time. Reservations only govern
/// admission. They are never reported as usage or written to the billing ledger.
pub struct TurnBudget {
    remaining: Decimal,
    reserved: Option<Decimal>,
}

impl TurnBudget {
    pub fn new(limit_micros: u64) -> Self {
        Self {
            remaining: Decimal::from_i128_with_scale(limit_micros.into(), 6),
            reserved: None,
        }
    }

    /// Without a provider tokenizer use one token per serialized byte as a
    /// conservative estimate. Include the full output and thinking allowance.
    pub fn reserve(
        &mut self,
        quote: Option<&CostSnapshot>,
        bytes: usize,
        max_output: u32,
    ) -> Result<bool, AccountingError> {
        self.reserved = None;
        let Some(quote) = quote else {
            // Unpriced routes remain subject to the host's shared byte/call caps.
            return Ok(true);
        };
        let input = u32::try_from(bytes).map_err(|_| AccountingError::ArithmeticOverflow)?;
        // Admission has only an upper bound on input. Reserve at the highest
        // reachable rates even for a discounted or partially priced tier.
        let base = quoted_rates(quote)?;
        let mut highest = [base.input, base.read, base.write]
            .into_iter()
            .flatten()
            .max();
        let mut output = base.output;
        if let Some(tier) = &quote.input_tier
            && input >= tier.starts_at
        {
            let extra = Rates::tier(tier)?;
            highest = [highest, extra.input, extra.read, extra.write]
                .into_iter()
                .flatten()
                .max();
            output = output.max(extra.output);
        }
        let amounts = [
            billable_cost(input, highest)?,
            billable_cost(max_output, output)?,
        ];
        let exchange = parse_decimal("exchange rate", &quote.exchange_rate)?;
        let multiplier = parse_decimal("multiplier", &quote.multiplier)?;
        let mut known = Decimal::ZERO;
        for amount in amounts.into_iter().flatten() {
            known = exact_add(known, amount)?;
        }
        let total = exact_mul(exact_mul(known, exchange)?, multiplier)?;
        self.reserved = Some(total);
        Ok(total <= self.remaining)
    }

    /// Consume the final cumulative amount once. Incomplete usage retains the
    /// reservation so an absent cache breakdown cannot buy another free step.
    pub fn settle(&mut self, display_cost: Option<&str>) -> Result<bool, AccountingError> {
        let charge = parse_optional_price("display cost", display_cost)?.or(self.reserved.take());
        if let Some(amount) = charge {
            self.remaining = self
                .remaining
                .checked_sub(amount)
                .ok_or(AccountingError::ArithmeticOverflow)?;
        }
        Ok(self.remaining >= Decimal::ZERO)
    }
}

/// Opt in to a paid write only when a single subsequent hit would save money.
pub fn cache_write_pays_off(quote: Option<&CostSnapshot>) -> Result<bool, AccountingError> {
    let Some(quote) = quote else { return Ok(false) };
    if let Some(tier) = &quote.input_tier
        && !Rates::tier(tier)?.cache_saves()?
    {
        return Ok(false);
    }
    quoted_rates(quote)?.cache_saves()
}

#[derive(Debug, PartialEq, Eq)]
pub struct CostSubtotal {
    pub known_amount: String,
    pub priced_requests: u64,
    pub confidence: Confidence,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CostAggregate {
    pub request_count: u64,
    pub unknown_original_requests: u64,
    pub unknown_display_requests: u64,
    pub original_subtotals: BTreeMap<String, CostSubtotal>,
    pub display_subtotals: BTreeMap<String, CostSubtotal>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AccountingError {
    #[error("accounting field must not be empty: {0}")]
    EmptyField(&'static str),
    #[error("accounting field is not a valid decimal: {0}")]
    InvalidDecimal(&'static str),
    #[error("accounting field must not be negative: {0}")]
    NegativeValue(&'static str),
    #[error("accounting field must be greater than zero: {0}")]
    NonPositiveValue(&'static str),
    #[error("decimal scale exceeds the exact accounting limit")]
    PrecisionLimit,
    #[error("decimal arithmetic exceeded supported precision")]
    ArithmeticOverflow,
    #[error("reported token categories do not match normalized input tokens")]
    InconsistentUsage,
    #[error("usage request id must not be empty")]
    EmptyRequestId,
    #[error("unknown cost snapshot contains a known amount")]
    InconsistentCostSnapshot,
    #[error("usage identity changed for an existing request id")]
    IdentityChanged,
    #[error("cumulative usage snapshot regressed at {0}")]
    SnapshotRegressed(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotWrite {
    Inserted,
    Updated,
    Duplicate,
}

#[derive(Default)]
pub struct UsageLedger {
    snapshots: BTreeMap<String, Usage>,
}

#[derive(Default)]
struct CurrencyAccumulator {
    amount: Decimal,
    priced_requests: u64,
    confidence: Option<Confidence>,
}

impl CurrencyAccumulator {
    fn include(&mut self, amount: &str, confidence: &Confidence) -> Result<(), AccountingError> {
        let amount = parse_decimal("cost", amount)?;
        self.amount = exact_add(self.amount, amount)?;
        self.priced_requests = self
            .priced_requests
            .checked_add(1)
            .ok_or(AccountingError::ArithmeticOverflow)?;
        match confidence {
            Confidence::Estimated => self.confidence = Some(Confidence::Estimated),
            Confidence::Reported if self.confidence.is_none() => {
                self.confidence = Some(Confidence::Reported)
            }
            Confidence::Reported | Confidence::Unknown => (),
        }
        Ok(())
    }

    fn finish(self) -> CostSubtotal {
        CostSubtotal {
            known_amount: self.amount.to_string(),
            priced_requests: self.priced_requests,
            confidence: self.confidence.unwrap_or(Confidence::Unknown),
        }
    }
}

// A sum may have more significant digits than any one Decimal. Keep the
// whole and fractional units separate so a large charge cannot round away
// another request's last decimal place.
#[derive(Default)]
struct ExactSum {
    whole: u128,
    fraction: u128,
    count: u64,
}

impl ExactSum {
    fn add(&mut self, value: Decimal) -> Result<(), AccountingError> {
        let units =
            u128::try_from(value.mantissa()).map_err(|_| AccountingError::NegativeValue("cost"))?;
        let scale = 10_u128.pow(value.scale());
        let base = 10_u128.pow(MAX_EXACT_SCALE);
        let fraction = self.fraction + (units % scale) * (base / scale);
        self.whole = self
            .whole
            .checked_add(units / scale + fraction / base)
            .ok_or(AccountingError::ArithmeticOverflow)?;
        self.fraction = fraction % base;
        self.count = self
            .count
            .checked_add(1)
            .ok_or(AccountingError::ArithmeticOverflow)?;
        Ok(())
    }

    fn amount(&self) -> String {
        let digits = format!("{}.{:028}", self.whole, self.fraction);
        digits.trim_end_matches('0').trim_end_matches('.').into()
    }
}

/// Session reporting keeps estimates separate from reported charges, even
/// when both use the same currency. Missing amounts are counted per side.
#[derive(Default)]
pub struct ChargeGroups {
    groups: BTreeMap<(bool, String), ExactSum>,
    unknown: u64,
}

impl ChargeGroups {
    pub fn include(
        &mut self,
        charge: Option<(&Confidence, &str, &str)>,
    ) -> Result<(), AccountingError> {
        let Some((confidence, currency, amount)) = charge else {
            self.unknown = self
                .unknown
                .checked_add(1)
                .ok_or(AccountingError::ArithmeticOverflow)?;
            return Ok(());
        };
        if *confidence == Confidence::Unknown {
            return Err(AccountingError::InconsistentCostSnapshot);
        }
        require_nonempty("currency", currency)?;
        // Bound corrupt or imported catalogs without returning partial totals.
        if currency.len() > 64 || currency.chars().any(char::is_control) {
            return Err(AccountingError::InconsistentCostSnapshot);
        }
        // Decimal also accepts separators and signs. The ledger stores only
        // unsigned base-ten digits and an optional nonempty fraction.
        let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        let valid = match amount.split_once('.') {
            Some((whole, fraction)) => {
                digits(whole) && digits(fraction) && fraction.len() <= MAX_EXACT_SCALE as usize
            }
            None => digits(amount),
        };
        if !valid {
            return Err(AccountingError::InvalidDecimal("cost"));
        }
        let value =
            Decimal::from_str_exact(amount).map_err(|_| AccountingError::InvalidDecimal("cost"))?;
        let key = (*confidence == Confidence::Estimated, currency.to_owned());
        if self.groups.len() >= 512 && !self.groups.contains_key(&key) {
            return Err(AccountingError::InconsistentCostSnapshot);
        }
        self.groups.entry(key).or_default().add(value)
    }

    pub fn finish(self) -> UsageAmounts {
        UsageAmounts {
            unknown_requests: WireU64(self.unknown),
            subtotals: self
                .groups
                .into_iter()
                .map(|((estimated, currency), sum)| UsageAmount {
                    currency,
                    confidence: if estimated {
                        Confidence::Estimated
                    } else {
                        Confidence::Reported
                    },
                    request_count: WireU64(sum.count),
                    amount: sum.amount(),
                })
                .collect(),
        }
    }
}

/// Sum known step costs by currency without turning unknown values into zero.
/// Callers provide one latest snapshot per request, as History and UsageLedger do.
pub fn aggregate_costs<'a, I>(usages: I) -> Result<CostAggregate, AccountingError>
where
    I: IntoIterator<Item = &'a Usage>,
{
    let mut result = CostAggregate {
        request_count: 0,
        unknown_original_requests: 0,
        unknown_display_requests: 0,
        original_subtotals: BTreeMap::new(),
        display_subtotals: BTreeMap::new(),
    };
    let mut original = BTreeMap::<String, CurrencyAccumulator>::new();
    let mut display = BTreeMap::<String, CurrencyAccumulator>::new();

    for usage in usages {
        result.request_count = result
            .request_count
            .checked_add(1)
            .ok_or(AccountingError::ArithmeticOverflow)?;
        let Some(cost) = usage.cost.as_ref() else {
            result.unknown_original_requests = result
                .unknown_original_requests
                .checked_add(1)
                .ok_or(AccountingError::ArithmeticOverflow)?;
            result.unknown_display_requests = result
                .unknown_display_requests
                .checked_add(1)
                .ok_or(AccountingError::ArithmeticOverflow)?;
            continue;
        };
        if cost.confidence == Confidence::Unknown
            && (cost.original_cost.is_some() || cost.display_cost.is_some())
        {
            return Err(AccountingError::InconsistentCostSnapshot);
        }

        if let Some(amount) = cost.original_cost.as_deref() {
            require_nonempty("currency", &cost.currency)?;
            original
                .entry(cost.currency.clone())
                .or_default()
                .include(amount, &cost.confidence)?;
        } else {
            result.unknown_original_requests = result
                .unknown_original_requests
                .checked_add(1)
                .ok_or(AccountingError::ArithmeticOverflow)?;
        }

        if let Some(amount) = cost.display_cost.as_deref() {
            require_nonempty("display currency", &cost.display_currency)?;
            display
                .entry(cost.display_currency.clone())
                .or_default()
                .include(amount, &cost.confidence)?;
        } else {
            result.unknown_display_requests = result
                .unknown_display_requests
                .checked_add(1)
                .ok_or(AccountingError::ArithmeticOverflow)?;
        }
    }

    result.original_subtotals = original
        .into_iter()
        .map(|(currency, total)| (currency, total.finish()))
        .collect();
    result.display_subtotals = display
        .into_iter()
        .map(|(currency, total)| (currency, total.finish()))
        .collect();
    Ok(result)
}

impl UsageLedger {
    pub fn apply(&mut self, snapshot: Usage) -> Result<SnapshotWrite, AccountingError> {
        if snapshot.request_id.is_empty() {
            return Err(AccountingError::EmptyRequestId);
        }
        if let Some(previous) = self.snapshots.get(&snapshot.request_id) {
            if previous.provider != snapshot.provider
                || previous.model != snapshot.model
                || previous.role != snapshot.role
            {
                return Err(AccountingError::IdentityChanged);
            }
            if previous == &snapshot {
                return Ok(SnapshotWrite::Duplicate);
            }
            ensure_monotonic("input_tokens", previous.input_tokens, snapshot.input_tokens)?;
            ensure_monotonic(
                "output_tokens",
                previous.output_tokens,
                snapshot.output_tokens,
            )?;
            ensure_monotonic(
                "reasoning_tokens",
                previous.reasoning_tokens,
                snapshot.reasoning_tokens,
            )?;
            ensure_monotonic(
                "cache_read_tokens",
                previous.cache_read_tokens,
                snapshot.cache_read_tokens,
            )?;
            ensure_monotonic(
                "cache_write_tokens",
                previous.cache_write_tokens,
                snapshot.cache_write_tokens,
            )?;
            ensure_monotonic("context_used", previous.context_used, snapshot.context_used)?;
            self.snapshots.insert(snapshot.request_id.clone(), snapshot);
            return Ok(SnapshotWrite::Updated);
        }
        self.snapshots.insert(snapshot.request_id.clone(), snapshot);
        Ok(SnapshotWrite::Inserted)
    }

    pub fn get(&self, request_id: &str) -> Option<&Usage> {
        self.snapshots.get(request_id)
    }

    pub fn request_count(&self) -> usize {
        self.snapshots.len()
    }

    pub fn snapshots(&self) -> impl Iterator<Item = &Usage> {
        self.snapshots.values()
    }
}

pub fn calculate_cost_snapshot(
    usage: &Usage,
    prices: &PriceSnapshot,
    conversion: &CostConversion,
) -> Result<CostSnapshot, AccountingError> {
    require_nonempty("price source", &prices.source)?;
    require_nonempty("price version", &prices.version)?;
    require_nonempty("currency", &prices.currency)?;
    require_nonempty("display currency", &conversion.display_currency)?;

    let base = Rates::parse(
        &prices.input_price,
        &prices.output_price,
        &prices.cache_read_price,
        &prices.cache_write_price,
    )?;
    let tier = prices.input_tier.as_deref().map(Rates::tier).transpose()?;
    let exchange_rate = parse_decimal("exchange rate", &conversion.exchange_rate)?;
    let multiplier = parse_decimal("multiplier", &conversion.multiplier)?;
    if exchange_rate <= Decimal::ZERO {
        return Err(AccountingError::NonPositiveValue("exchange rate"));
    }
    if multiplier < Decimal::ZERO {
        return Err(AccountingError::NegativeValue("multiplier"));
    }

    let maximum_price_scale = base
        .maximum_scale()
        .max(tier.map_or(0, Rates::maximum_scale));
    if maximum_price_scale + 6 + exchange_rate.scale() + multiplier.scale() > MAX_EXACT_SCALE {
        return Err(AccountingError::PrecisionLimit);
    }

    let mut original_cost = None;
    let mut display_cost = None;
    let mut confidence = Confidence::Unknown;
    let counts = normalized_counts(usage)?;
    // Every cumulative report is priced from the frozen schedule, never
    // from a previous subtotal or from the serialized request byte estimate.
    let rates = match (&prices.input_tier, tier, usage.input_tokens) {
        (Some(rule), Some(rates), Some(n)) if n >= rule.starts_at => rates,
        _ => base,
    };
    if usage.confidence != Confidence::Unknown
        && let Some((uncached, cache_read, cache_write, output)) = counts
        && let Some(cost) = sum_cost([
            billable_cost(uncached, rates.input)?,
            billable_cost(cache_read, rates.read)?,
            billable_cost(cache_write, rates.write)?,
            billable_cost(output, rates.output)?,
        ])?
    {
        let converted = exact_mul(exact_mul(cost, exchange_rate)?, multiplier)?;
        original_cost = Some(cost.to_string());
        display_cost = Some(converted.to_string());
        confidence = Confidence::Estimated;
    }

    Ok(CostSnapshot {
        confidence,
        source: prices.source.clone(),
        price_version: prices.version.clone(),
        price_effective_from_ms: prices.effective_from_ms.map(WireU64),
        input_tier: prices.input_tier.clone(),
        input_price: base.input.map(|value| value.to_string()),
        output_price: base.output.map(|value| value.to_string()),
        cache_read_price: base.read.map(|value| value.to_string()),
        cache_write_price: base.write.map(|value| value.to_string()),
        currency: prices.currency.clone(),
        display_currency: conversion.display_currency.clone(),
        exchange_rate: exchange_rate.to_string(),
        multiplier: multiplier.to_string(),
        original_cost,
        display_cost,
    })
}

fn normalized_counts(usage: &Usage) -> Result<Option<(u32, u32, u32, u32)>, AccountingError> {
    let (Some(input), Some(uncached), Some(cache_read), Some(cache_write), Some(output)) = (
        usage.input_tokens,
        usage.uncached_tokens,
        usage.cache_read_tokens,
        usage.cache_write_tokens,
        usage.output_tokens,
    ) else {
        return Ok(None);
    };
    let sum = uncached
        .checked_add(cache_read)
        .and_then(|value| value.checked_add(cache_write))
        .ok_or(AccountingError::InconsistentUsage)?;
    if input != sum {
        return Err(AccountingError::InconsistentUsage);
    }
    Ok(Some((uncached, cache_read, cache_write, output)))
}

// Decimal's checked operations can still drop fractional digits to fit the
// mantissa. Never publish a rounded charge or use one for budget admission.
fn exact_add(left: Decimal, right: Decimal) -> Result<Decimal, AccountingError> {
    let sum = left
        .checked_add(right)
        .ok_or(AccountingError::ArithmeticOverflow)?;
    if sum.scale() < left.scale().max(right.scale())
        && sum.checked_sub(left.max(right)) != Some(left.min(right))
    {
        return Err(AccountingError::PrecisionLimit);
    }
    Ok(sum)
}

fn exact_mul(left: Decimal, right: Decimal) -> Result<Decimal, AccountingError> {
    let product = left
        .checked_mul(right)
        .ok_or(AccountingError::ArithmeticOverflow)?;
    let scale = left.scale() + right.scale();
    if product.scale() < scale && !left.is_zero() && !right.is_zero() {
        // A shorter scale is exact only if the discarded digits were zero.
        let units = left.mantissa().checked_mul(right.mantissa());
        let restored = 10_i128
            .checked_pow(scale - product.scale())
            .and_then(|factor| product.mantissa().checked_mul(factor));
        if units.is_none() || units != restored {
            return Err(AccountingError::PrecisionLimit);
        }
    }
    Ok(product)
}

fn billable_cost(tokens: u32, price: Option<Decimal>) -> Result<Option<Decimal>, AccountingError> {
    if tokens == 0 {
        return Ok(Some(Decimal::ZERO));
    }
    let Some(price) = price else {
        return Ok(None);
    };
    if price.scale() + 6 > MAX_EXACT_SCALE {
        return Err(AccountingError::PrecisionLimit);
    }
    exact_mul(price, Decimal::from(tokens))?
        .checked_div(Decimal::from(TOKENS_PER_MILLION))
        .map(Some)
        .ok_or(AccountingError::ArithmeticOverflow)
}

fn sum_cost(costs: [Option<Decimal>; 4]) -> Result<Option<Decimal>, AccountingError> {
    let mut total = Decimal::ZERO;
    for cost in costs {
        let Some(cost) = cost else {
            return Ok(None);
        };
        total = exact_add(total, cost)?;
    }
    Ok(Some(total))
}

fn parse_optional_price(
    field: &'static str,
    value: Option<&str>,
) -> Result<Option<Decimal>, AccountingError> {
    value.map(|value| parse_decimal(field, value)).transpose()
}

fn parse_decimal(field: &'static str, value: &str) -> Result<Decimal, AccountingError> {
    let decimal =
        Decimal::from_str_exact(value).map_err(|_| AccountingError::InvalidDecimal(field))?;
    if decimal < Decimal::ZERO {
        return Err(AccountingError::NegativeValue(field));
    }
    Ok(decimal)
}

fn require_nonempty(field: &'static str, value: &str) -> Result<(), AccountingError> {
    if value.trim().is_empty() {
        Err(AccountingError::EmptyField(field))
    } else {
        Ok(())
    }
}

fn ensure_monotonic(
    field: &'static str,
    previous: Option<u32>,
    current: Option<u32>,
) -> Result<(), AccountingError> {
    match (previous, current) {
        (Some(previous), Some(current)) if current < previous => {
            Err(AccountingError::SnapshotRegressed(field))
        }
        (Some(_), None) => Err(AccountingError::SnapshotRegressed(field)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flint_protocol::ModelRole;

    fn usage(
        input: Option<u32>,
        output: Option<u32>,
        uncached: Option<u32>,
        cache_read: Option<u32>,
        cache_write: Option<u32>,
    ) -> Usage {
        Usage {
            request_id: "request-1".into(),
            provider: "provider".into(),
            model: "model".into(),
            role: ModelRole::Executor,
            confidence: Confidence::Reported,
            input_tokens: input,
            output_tokens: output,
            reasoning_tokens: Some(1),
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            uncached_tokens: uncached,
            context_used: input,
            context_limit: None,
            cost: None,
        }
    }

    fn prices() -> PriceSnapshot {
        PriceSnapshot {
            source: "fixture-price-book".into(),
            version: "2026-12-01".into(),
            input_tier: None,
            effective_from_ms: None,
            currency: "USD".into(),
            input_price: Some("2".into()),
            output_price: Some("4".into()),
            cache_read_price: Some("0.5".into()),
            cache_write_price: Some("1".into()),
        }
    }

    fn conversion() -> CostConversion {
        CostConversion {
            display_currency: "CNY".into(),
            exchange_rate: "7".into(),
            multiplier: "1.5".into(),
        }
    }

    fn cost_snapshot(
        confidence: Confidence,
        currency: &str,
        original_cost: Option<&str>,
        display_cost: Option<&str>,
    ) -> CostSnapshot {
        CostSnapshot {
            confidence,
            source: "fixture-price-book".into(),
            price_version: "v1".into(),
            input_tier: None,
            price_effective_from_ms: None,
            input_price: Some("2".into()),
            output_price: Some("4".into()),
            cache_read_price: None,
            cache_write_price: None,
            currency: currency.into(),
            display_currency: "CNY".into(),
            exchange_rate: "7".into(),
            multiplier: "1".into(),
            original_cost: original_cost.map(str::to_owned),
            display_cost: display_cost.map(str::to_owned),
        }
    }

    #[test]
    fn input_tier_prices_the_whole_request_and_reserves_before_dispatch()
    -> Result<(), AccountingError> {
        let mut prices = prices();
        prices.input_tier = Some(Box::new(flint_protocol::InputPriceTier {
            starts_at: 15,
            input_price: Some("5".into()),
            output_price: Some("8".into()),
            cache_read_price: Some("1".into()),
            cache_write_price: Some("3".into()),
        }));
        let initial =
            calculate_cost_snapshot(&usage(None, None, None, None, None), &prices, &conversion())?;
        assert_eq!(initial.display_cost, None);
        assert_eq!(initial.input_tier, prices.input_tier);
        assert!(cache_write_pays_off(Some(&initial))?);
        for (input, expected) in [(14, "0.0000375"), (15, "0.000091"), (16, "0.000096")] {
            let row = usage(Some(input), Some(4), Some(input - 5), Some(3), Some(2));
            let quote = calculate_cost_snapshot(&row, &prices, &conversion())?;
            assert_eq!(quote.input_tier, initial.input_tier);
            assert_eq!(quote.input_price, initial.input_price);
            assert_eq!(
                quote
                    .original_cost
                    .as_deref()
                    .map(Decimal::from_str_exact)
                    .transpose()
                    .expect("amount"),
                Some(Decimal::from_str_exact(expected).expect("expected"))
            );
        }
        let mut budget = TurnBudget::new(1123);
        assert!(budget.reserve(Some(&initial), 14, 4)?);
        assert!(!budget.reserve(Some(&initial), 15, 4)?);
        let mut budget = TurnBudget::new(1124);
        assert!(budget.reserve(Some(&initial), 15, 4)?);
        assert!(budget.settle(None)?);
        assert!(!budget.reserve(Some(&initial), 1, 1)?);
        prices.input_tier.as_mut().expect("tier").cache_read_price = None;
        let row = usage(Some(15), Some(4), Some(10), Some(3), Some(2));
        let unpriced = calculate_cost_snapshot(&row, &prices, &conversion())?;
        assert_eq!(unpriced.display_cost, None);
        assert!(!cache_write_pays_off(Some(&unpriced))?);
        prices.input_tier.as_mut().expect("tier").starts_at = 0;
        assert!(calculate_cost_snapshot(&row, &prices, &conversion()).is_err());
        Ok(())
    }

    #[test]
    fn price_snapshot_uses_exclusive_categories_and_exact_decimal_math()
    -> Result<(), AccountingError> {
        let usage = usage(Some(15), Some(4), Some(10), Some(3), Some(2));
        let mut prices = prices();
        prices.effective_from_ms = Some(1_800_000_000_000);
        let cost = calculate_cost_snapshot(&usage, &prices, &conversion())?;
        assert_eq!(cost.confidence, Confidence::Estimated);
        assert_eq!(cost.original_cost.as_deref(), Some("0.0000395"));
        assert_eq!(cost.display_cost.as_deref(), Some("0.00041475"));
        assert_eq!(
            cost.price_effective_from_ms,
            Some(WireU64(1_800_000_000_000))
        );
        assert_eq!(cost.input_price.as_deref(), Some("2"));
        assert_eq!(cost.cache_read_price.as_deref(), Some("0.5"));
        Ok(())
    }

    #[test]
    fn unknown_tokens_or_prices_remain_unknown() -> Result<(), AccountingError> {
        let mut usage = usage(Some(15), Some(4), Some(10), Some(3), None);
        let cost = calculate_cost_snapshot(&usage, &prices(), &conversion())?;
        assert_eq!(cost.confidence, Confidence::Unknown);
        assert_eq!(cost.original_cost, None);
        assert_eq!(cost.display_cost, None);

        usage.cache_write_tokens = Some(0);
        usage.input_tokens = Some(13);
        usage.context_used = Some(13);
        let mut prices = prices();
        prices.cache_read_price = None;
        let cost = calculate_cost_snapshot(&usage, &prices, &conversion())?;
        assert_eq!(cost.confidence, Confidence::Unknown);
        assert_eq!(cost.display_cost, None);
        Ok(())
    }

    #[test]
    fn replayed_usage_is_idempotent_and_old_cumulative_values_are_rejected()
    -> Result<(), AccountingError> {
        let mut ledger = UsageLedger::default();
        let first = usage(Some(10), Some(2), Some(10), Some(0), Some(0));
        assert_eq!(ledger.apply(first)?, SnapshotWrite::Inserted);
        assert_eq!(
            ledger.apply(usage(Some(10), Some(2), Some(10), Some(0), Some(0)))?,
            SnapshotWrite::Duplicate
        );
        assert_eq!(ledger.request_count(), 1);

        assert_eq!(
            ledger.apply(usage(Some(10), Some(3), Some(10), Some(0), Some(0)))?,
            SnapshotWrite::Updated
        );
        assert_eq!(ledger.request_count(), 1);
        assert!(matches!(
            ledger.apply(usage(Some(10), Some(2), Some(10), Some(0), Some(0))),
            Err(AccountingError::SnapshotRegressed("output_tokens"))
        ));
        Ok(())
    }

    #[test]
    fn budget_retains_unknowns_reconciles_hits_and_preserves_sub_micro_costs()
    -> Result<(), AccountingError> {
        let mut quote = calculate_cost_snapshot(
            &usage(None, None, None, None, None),
            &prices(),
            &conversion(),
        )?;
        quote.cache_write_price = Some("2.5".into());
        assert!(cache_write_pays_off(Some(&quote))?);
        // One input and one output at the highest applicable rates, including
        // conversion and multiplier, cost 68.25 micro-units.
        let mut budget = TurnBudget::new(137);
        assert!(budget.reserve(Some(&quote), 1, 1)?);
        assert!(budget.settle(None)?);
        assert!(budget.reserve(Some(&quote), 1, 1)?);
        assert!(budget.settle(Some("0.00000051"))?);
        assert!(!budget.reserve(Some(&quote), 1, 1)?);
        let mut budget = TurnBudget::new(69);
        assert!(budget.reserve(Some(&quote), 1, 1)?);
        assert!(!budget.settle(Some("0.000069001"))?);
        quote.cache_write_price = Some("3.5".into());
        assert!(!cache_write_pays_off(Some(&quote))?);
        quote.cache_read_price = None;
        assert!(!cache_write_pays_off(Some(&quote))?);
        assert!(!cache_write_pays_off(None)?);
        Ok(())
    }

    #[test]
    fn cache_normalization_can_be_refined_without_rejecting_a_valid_update()
    -> Result<(), AccountingError> {
        let mut ledger = UsageLedger::default();
        assert_eq!(
            ledger.apply(usage(Some(15), Some(4), Some(13), Some(2), Some(0)))?,
            SnapshotWrite::Inserted
        );
        assert_eq!(
            ledger.apply(usage(Some(15), Some(4), Some(12), Some(3), Some(0)))?,
            SnapshotWrite::Updated
        );
        Ok(())
    }

    #[test]
    fn session_charge_groups_reject_invalid_amounts_and_excess_groups()
    -> Result<(), AccountingError> {
        let mut groups = ChargeGroups::default();
        let reported = &Confidence::Reported;
        for invalid in [
            "-0.01",
            "NaN",
            "0.00000000000000000000000000001",
            "1_0",
            "1e5",
            "+4",
            ".1",
            "1.",
        ] {
            assert!(
                groups.include(Some((reported, "USD", invalid))).is_err(),
                "{invalid}"
            );
        }
        assert!(
            groups
                .include(Some((&Confidence::Unknown, "USD", "0")))
                .is_err()
        );
        for currency in [" ", "USD\nCNY", &"金".repeat(22)] {
            assert!(groups.include(Some((reported, currency, "0"))).is_err());
        }
        for n in 0..512 {
            groups.include(Some((reported, &n.to_string(), "0")))?;
        }
        assert!(groups.include(Some((reported, "512", "0"))).is_err());
        groups.include(Some((reported, "0", "1")))?;
        let amounts = groups.finish();
        assert_eq!(amounts.subtotals.len(), 512);
        assert_eq!(amounts.subtotals[0].request_count, WireU64(2));
        assert_eq!(amounts.subtotals[0].amount, "1");
        Ok(())
    }

    #[test]
    fn session_charge_groups_keep_carries_and_full_width_subtotals() -> Result<(), AccountingError>
    {
        let mut groups = ChargeGroups::default();
        let max = Decimal::MAX.to_string();
        for amount in [
            max.as_str(),
            max.as_str(),
            "0.9999999999999999999999999999",
            "0.0000000000000000000000000002",
        ] {
            groups.include(Some((&Confidence::Estimated, "USD", amount)))?;
        }
        assert_eq!(
            groups.finish().subtotals[0].amount,
            "158456325028528675187087900671.0000000000000000000000000001"
        );
        Ok(())
    }

    #[test]
    fn aggregates_costs_by_currency_and_keeps_unknowns_incomplete() -> Result<(), AccountingError> {
        let mut first = usage(Some(10), Some(2), Some(10), Some(0), Some(0));
        first.cost = Some(cost_snapshot(
            Confidence::Estimated,
            "USD",
            Some("0.01"),
            Some("0.1"),
        ));
        let mut second = usage(Some(10), Some(2), Some(10), Some(0), Some(0));
        second.request_id = "request-2".into();
        second.cost = Some(cost_snapshot(
            Confidence::Reported,
            "EUR",
            Some("0.02"),
            Some("0.2"),
        ));
        let unknown = usage(Some(10), Some(2), Some(10), Some(0), Some(0));

        let total = aggregate_costs([&first, &second, &unknown])?;
        assert_eq!(total.request_count, 3);
        assert_eq!(total.unknown_original_requests, 1);
        assert_eq!(total.unknown_display_requests, 1);
        assert_eq!(total.original_subtotals["USD"].known_amount, "0.01");
        assert_eq!(total.original_subtotals["EUR"].known_amount, "0.02");
        assert_eq!(total.display_subtotals["CNY"].known_amount, "0.3");
        assert_eq!(total.display_subtotals["CNY"].priced_requests, 2);
        assert_eq!(
            total.display_subtotals["CNY"].confidence,
            Confidence::Estimated
        );
        Ok(())
    }

    #[test]
    fn rejects_inexact_scale_and_inconsistent_normalized_input() {
        let mut invalid_conversion = conversion();
        invalid_conversion.multiplier = "0.1234567890123456789012345678".into();
        assert!(matches!(
            calculate_cost_snapshot(
                &usage(Some(15), Some(4), Some(10), Some(3), Some(2)),
                &prices(),
                &invalid_conversion
            ),
            Err(AccountingError::PrecisionLimit)
        ));

        assert!(matches!(
            calculate_cost_snapshot(
                &usage(Some(16), Some(4), Some(10), Some(3), Some(2)),
                &prices(),
                &conversion()
            ),
            Err(AccountingError::InconsistentUsage)
        ));
    }
}
