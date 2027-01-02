use flint_core::{
    AccountingError, CostConversion, EffectivePrice, PriceBook, PricePriority, StopHook,
    calculate_cost_snapshot,
};
use flint_protocol::{Confidence, InputPriceTier, ModelRole, Usage};
use rust_decimal::Decimal;
use std::{fs, io, path::Path, time::Duration};

#[test]
fn catalog_exposes_exact_versioned_quotes_and_vendor_aliases() {
    assert_eq!(PriceBook::catalog_version(), "text-usd-2027-01");
    for (provider, model, canonical, input, limit) in [
        (
            " OpenAI ",
            " OPENAI/GPT-4O-MINI-2024-07-18 ",
            "openai",
            "0.15",
            128_000,
        ),
        (
            "anthropic",
            "Claude-Sonnet-4-5-20250929",
            "anthropic",
            "3",
            200_000,
        ),
        ("GOOGLE", "gemini-2.5-pro", "google", "1.25", 1_048_576),
        ("deepseek", "DEEPSEEK-FLASH", "deepseek", "0.30", 1_000_000),
        ("Alibaba", "qwen/Qwen3.5-PLUS", "qwen", "0.40", 1_000_000),
        ("zai", "zhipu/glm-5", "zhipu", "1", 200_000),
        ("moonshot", "kimi-k3", "moonshot", "3", 256_000),
        ("x-ai", "xai/GROK-4.7", "xai", "2", 256_000),
    ] {
        let row = PriceBook::catalog_entry(provider, model).expect("listed model");
        assert_eq!(row.provider, canonical);
        assert_eq!(row.context_limit, Some(limit));
        assert_eq!(row.prices.version, PriceBook::catalog_version());
        assert_eq!(row.prices.currency, "USD");
        assert_eq!(row.prices.input_price.as_deref(), Some(input));
        assert_eq!(PriceBook::reference(model).as_ref(), Some(&row.prices));
        assert!(PriceBook::catalog().contains(row));
    }
    let mut owned = PriceBook::reference("gpt-4o-mini").expect("quote");
    owned.input_price = None;
    assert_ne!(Some(owned), PriceBook::reference("gpt-4o-mini-2024-07-18"));
    assert_eq!(
        PriceBook::reference("gpt-4o-mini"),
        PriceBook::reference("gpt-4o-mini-2024-07-18")
    );
    for id in [
        "unknown",
        "gpt-4o-mini-2099-01-01",
        "gpt-6.3-custom",
        "openai/openai/gpt-4o",
    ] {
        assert!(PriceBook::reference(id).is_none());
        assert!(PriceBook::catalog_entry("openai", id).is_none());
    }
    assert!(PriceBook::catalog_entry("google", "gpt-4o").is_none());
}

#[test]
fn automatic_estimates_respect_known_providers_and_never_guess_versions() {
    let quote = PriceBook::reference_for_provider;
    assert_eq!(quote("google", "OpenAI", "gpt-4o"), None);
    assert_eq!(quote("local", "Google", "openai/gpt-4o"), None);
    assert_eq!(quote("local", "OpenAI", "openai /gpt-4o"), None);
    assert_eq!(quote("local", "OpenAI", "gpt-4o-next"), None);
    assert_eq!(quote("local", "Other", "gpt-4o-next"), None);
    assert_eq!(
        quote("local", "Other", "gpt-4o"),
        PriceBook::reference("gpt-4o")
    );
    assert_eq!(
        quote("local", " Alibaba ", "QWEN/qwen-plus"),
        PriceBook::reference("qwen-plus")
    );
}

fn usage(input: u32, read: u32, write: u32, output: u32) -> Usage {
    Usage {
        request_id: "priced-request".into(),
        provider: "example".into(),
        model: "custom".into(),
        role: ModelRole::Executor,
        confidence: Confidence::Reported,
        input_tokens: Some(input),
        uncached_tokens: Some(input - read - write),
        cache_read_tokens: Some(read),
        cache_write_tokens: Some(write),
        output_tokens: Some(output),
        reasoning_tokens: None,
        context_used: Some(input),
        context_limit: None,
        cost: None,
    }
}

fn usd() -> CostConversion {
    CostConversion {
        display_currency: "USD".into(),
        exchange_rate: "1".into(),
        multiplier: "1".into(),
    }
}

#[test]
fn reference_tiers_reprice_the_request_when_cached_tokens_cross_the_boundary()
-> Result<(), Box<dyn std::error::Error>> {
    // One cache read and one output token in every request. With Sonnet,
    // the last input token is a five-minute cache write.
    for (id, input, writes, expected) in [
        ("anthropic/claude-sonnet-4-5", 200_000, 1, "0.60001305"),
        ("anthropic/claude-sonnet-4-5", 200_001, 1, "1.2000246"),
        ("anthropic/claude-sonnet-4-5", 200_002, 1, "1.2000306"),
        ("google/gemini-2.5-pro", 200_000, 0, "0.250008875"),
        ("google/gemini-2.5-pro", 200_001, 0, "0.50001525"),
        ("google/gemini-3-pro-preview", 200_000, 0, "0.4000102"),
        ("google/gemini-3-pro-preview", 200_001, 0, "0.8000184"),
        ("openai/gpt-5.4", 272_000, 0, "0.68001275"),
        ("openai/gpt-5.4", 272_001, 0, "1.360023"),
    ] {
        let quote = PriceBook::reference(id).expect("listed quote");
        let cost = calculate_cost_snapshot(&usage(input, 1, writes, 1), &quote, &usd())?;
        assert_eq!(cost.input_tier, quote.input_tier);
        assert_eq!(cost.confidence, Confidence::Estimated);
        assert_eq!(
            Decimal::from_str_exact(&cost.original_cost.expect("priced"))?,
            Decimal::from_str_exact(expected)?,
            "{id}: {input}"
        );
    }
    Ok(())
}

#[test]
fn one_token_cache_charges_and_unknown_categories_remain_distinct()
-> Result<(), Box<dyn std::error::Error>> {
    for (id, read, write, amount) in [
        ("openai/gpt-5-nano", 1, 0, "0.000000005"),
        ("deepseek/deepseek-v3", 1, 0, "0.00000007"),
        ("deepseek/deepseek-r1", 1, 0, "0.00000014"),
        ("anthropic/claude-haiku-4-5", 0, 1, "0.00000125"),
        ("anthropic/claude-opus-4", 0, 1, "0.00001875"),
    ] {
        let quote = PriceBook::reference(id).expect("listed quote");
        let cost = calculate_cost_snapshot(&usage(1, read, write, 0), &quote, &usd())?;
        assert_eq!(
            Decimal::from_str_exact(&cost.original_cost.expect("priced"))?,
            Decimal::from_str_exact(amount)?,
            "{id}"
        );
    }
    for (id, counts) in [
        ("o3-pro", usage(1, 1, 0, 0)),
        ("deepseek-r1", usage(1, 0, 1, 0)),
        ("gemini-3-pro", usage(200_001, 0, 1, 0)),
        ("gpt-5.4-pro", usage(272_001, 1, 0, 0)),
    ] {
        let quote = PriceBook::reference(id).expect("listed quote");
        let cost = calculate_cost_snapshot(&counts, &quote, &usd())?;
        assert_eq!(cost.confidence, Confidence::Unknown, "{id}");
        assert_eq!((cost.original_cost, cost.display_cost), (None, None));
    }
    Ok(())
}

#[test]
fn maximum_token_counts_keep_tier_and_cache_charges_exact() -> Result<(), AccountingError> {
    let quote = PriceBook::reference("claude-sonnet-4-5").expect("tiered quote");
    for (read, write, rate) in [(0, 0, "6"), (u32::MAX, 0, "0.6"), (0, u32::MAX, "7.5")] {
        let counts = usage(u32::MAX, read, write, u32::MAX);
        let cost = calculate_cost_snapshot(&counts, &quote, &usd())?;
        let expected = Decimal::from(u32::MAX)
            * (Decimal::from_str_exact(rate).expect("input") + Decimal::new(225, 1))
            / Decimal::from(1_000_000);
        assert_eq!(
            Decimal::from_str_exact(&cost.original_cost.expect("priced")).expect("exact"),
            expected
        );
    }
    let mut invalid = usage(u32::MAX, u32::MAX, 0, 0);
    invalid.cache_write_tokens = Some(1);
    assert_eq!(
        calculate_cost_snapshot(&invalid, &quote, &usd()),
        Err(AccountingError::InconsistentUsage)
    );
    Ok(())
}

#[test]
fn custom_cache_charges_cannot_silently_round_at_decimal_limits() {
    let mut prices = PriceBook::reference("gpt-4o-mini").expect("quote");
    let hit = usage(1, 1, 0, 0);
    prices.cache_read_price = Some("12345678901234567890123456789.1".into());
    assert_eq!(
        calculate_cost_snapshot(&hit, &prices, &usd()),
        Err(AccountingError::InvalidDecimal("cache read price"))
    );

    prices.cache_read_price = Some("1.0000000000000000000001".into());
    let hits = usage(u32::MAX, u32::MAX, 0, 0);
    assert_eq!(
        calculate_cost_snapshot(&hits, &prices, &usd()),
        Err(AccountingError::PrecisionLimit)
    );

    prices.input_price = Some("1".into());
    prices.cache_read_price = Some("0.0000000000000000000001".into());
    let mixed = usage(9_000_001, 1, 0, 0);
    assert_eq!(
        calculate_cost_snapshot(&mixed, &prices, &usd()),
        Err(AccountingError::PrecisionLimit)
    );
}

#[test]
fn tier_threshold_includes_both_cache_categories_and_reprices_the_whole_request()
-> Result<(), Box<dyn std::error::Error>> {
    let mut prices = PriceBook::reference("claude-haiku-5-5").expect("base");
    // A user-defined schedule, not a second tier implied by the catalog.
    let upper = PriceBook::reference("claude-opus-4-5").expect("upper");
    prices.input_tier = Some(Box::new(InputPriceTier {
        starts_at: 4,
        input_price: upper.input_price,
        output_price: upper.output_price,
        cache_read_price: upper.cache_read_price,
        cache_write_price: upper.cache_write_price,
    }));
    let book = PriceBook::new(vec![EffectivePrice {
        provider: "example".into(),
        model: "custom".into(),
        priority: PricePriority::UserOverride,
        effective_from_ms: 10,
        effective_until_ms: Some(20),
        prices,
    }])?;
    let mut snapshot = book.select("example", "custom", 10).expect("active");
    assert!(book.select("example", "custom", 20).is_none());
    for (input, expected) in [(3, "0.000000735"), (4, "0.00004175"), (5, "0.00004675")] {
        let cost = calculate_cost_snapshot(&usage(input, 1, 1, 1), &snapshot, &usd())?;
        assert_eq!(cost.confidence, Confidence::Estimated);
        assert_eq!(
            Decimal::from_str_exact(&cost.original_cost.expect("priced"))?,
            Decimal::from_str_exact(expected)?
        );
    }
    snapshot
        .input_tier
        .as_mut()
        .expect("tier")
        .cache_write_price = None;
    let cost = calculate_cost_snapshot(&usage(4, 1, 1, 1), &snapshot, &usd())?;
    assert_eq!(cost.confidence, Confidence::Unknown);
    assert_eq!((cost.original_cost, cost.display_cost), (None, None));
    Ok(())
}

#[test]
fn tiny_cache_charges_are_exact_and_missing_rates_are_never_zero_filled()
-> Result<(), AccountingError> {
    let hit = usage(1, 1, 0, 0);
    let mut prices = PriceBook::reference("deepseek-flash").expect("quote");
    let cost = calculate_cost_snapshot(&hit, &prices, &usd())?;
    assert_eq!(cost.original_cost.as_deref(), Some("0.000000006"));
    prices.cache_read_price = Some("0.0000000000000000000001".into());
    let cost = calculate_cost_snapshot(&hit, &prices, &usd())?;
    assert_eq!(
        cost.original_cost.as_deref(),
        Some("0.0000000000000000000000000001")
    );
    let mut conversion = usd();
    conversion.multiplier = "1.1".into();
    assert_eq!(
        calculate_cost_snapshot(&hit, &prices, &conversion),
        Err(AccountingError::PrecisionLimit)
    );

    let unknown = PriceBook::reference("qwen-plus").expect("quote");
    assert_eq!(
        calculate_cost_snapshot(&hit, &unknown, &usd())?.original_cost,
        None
    );
    assert!(
        calculate_cost_snapshot(&usage(1, 0, 0, 0), &unknown, &usd())?
            .original_cost
            .is_some()
    );
    Ok(())
}

#[test]
fn empty_and_single_stack_projects_only_offer_disabled_fixed_commands() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    assert!(StopHook::detect_presets(temp.path())?.is_empty());
    for (marker, program, args) in [
        ("Cargo.toml", "cargo", &["test"][..]),
        ("package.json", "npm", &["test"]),
        ("pyproject.toml", "pytest", &[]),
        ("pytest.ini", "pytest", &[]),
        ("pubspec.yaml", "flutter", &["test"]),
        ("go.mod", "go", &["test", "./..."]),
    ] {
        let file = temp.path().join(marker);
        // Even invalid manifest bytes must not be interpreted.
        fs::write(&file, [0xff, 0])?;
        let suggestions = StopHook::detect_presets(temp.path())?;
        assert_eq!(suggestions.len(), 1, "{marker}");
        let preset = &suggestions[0];
        assert_eq!(preset.working_directory, Path::new("."));
        assert_eq!((preset.program, preset.args), (program, args));
        assert!(!preset.id.is_empty() && !preset.enabled);
        assert!(!preset.timeout.is_zero() && preset.timeout <= Duration::from_secs(300));
        assert!(!preset.description_zh.is_ascii());
        assert!(!preset.description_en.is_empty() && preset.description_en.is_ascii());
        fs::remove_file(file)?;
    }
    Ok(())
}

#[test]
fn mixed_workspace_keeps_subproject_paths_out_of_the_command() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::create_dir_all(root.join("apps/desktop"))?;
    fs::create_dir(root.join("ui & docs"))?;
    for name in ["line\u{2028}break", "dir\u{202e}name", "bidi\u{2066}"] {
        fs::create_dir(root.join(name))?;
        fs::write(root.join(name).join("go.mod"), [])?;
    }
    fs::write(root.join("Cargo.toml"), [])?;
    fs::write(root.join("apps/desktop/pubspec.yaml"), [])?;
    fs::write(
        root.join("ui & docs/package.json"),
        r#"{"scripts":{"test":"custom"}}"#,
    )?;
    let suggestions = StopHook::detect_presets(root)?;
    assert_eq!(suggestions.len(), 3);
    for (preset, (directory, program)) in suggestions.iter().zip([
        (".", "cargo"),
        ("apps/desktop", "flutter"),
        ("ui & docs", "npm"),
    ]) {
        assert_eq!(preset.working_directory, Path::new(directory));
        assert_eq!(preset.program, program);
        assert_eq!(preset.args, ["test"]);
        assert!(!preset.enabled);
    }
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn ignores_external_marker_links_and_redirected_subprojects() -> io::Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::{symlink as link_dir, symlink as link_file};
    #[cfg(windows)]
    use std::os::windows::fs::{symlink_dir as link_dir, symlink_file as link_file};

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("workspace");
    let outside = temp.path().join("other");
    fs::create_dir_all(root.join("apps"))?;
    fs::create_dir_all(outside.join("nested"))?;
    fs::write(root.join("go.mod"), [])?;
    fs::write(outside.join("Cargo.toml"), [])?;
    link_file(outside.join("Cargo.toml"), root.join("Cargo.toml"))?;
    link_dir(&outside, root.join("apps/desktop"))?;
    link_dir(&outside, root.join("other"))?;
    #[cfg(windows)]
    {
        // Fixture setup only. A junction may have a different file type from a symlink.
        let result = std::process::Command::new("cmd.exe")
            .current_dir(&root)
            .args(["/D", "/C", "mklink", "/J", "redirect", r"..\other"])
            .output()?;
        assert!(result.status.success(), "junction creation failed");
        for path in ["redirect", "redirect/nested"] {
            assert!(StopHook::detect_presets(&root.join(path)).is_err());
            assert!(StopHook::suggest_presets(&root.join(path)).is_err());
        }
    }
    let suggestions = StopHook::detect_presets(&root)?;
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0].program, "go");
    assert!(StopHook::detect_presets(&root.join("other")).is_err());
    assert!(StopHook::detect_presets(&root.join("other/nested")).is_err());
    Ok(())
}
