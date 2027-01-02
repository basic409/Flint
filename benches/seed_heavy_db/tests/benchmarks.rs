//! Exercise the public example commands under ordinary cargo test. This package
//! already has serde_json and tempfile, so the PTY fixture needs no new dependencies.
use serde_json::{Value, json};
use std::{error::Error, fs, path::Path, process::Command};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn cargo(action: &str, package: &str, name: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO"));
    cmd.current_dir(env!("CARGO_MANIFEST_DIR")).args([
        action,
        "--quiet",
        "--offline",
        "--locked",
        "--profile",
        if cfg!(debug_assertions) {
            "dev"
        } else {
            "release"
        },
        "-p",
        package,
        "--example",
        name,
    ]);
    cmd
}

fn example(package: &str, name: &str) -> Command {
    let mut cmd = cargo("run", package, name);
    cmd.arg("--");
    cmd
}

fn fixture() -> Result<tempfile::TempDir> {
    let tmp = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../TMP");
    fs::create_dir_all(&tmp)?;
    Ok(tempfile::Builder::new()
        .prefix("overlap-")
        .tempdir_in(tmp)?)
}

fn report(cmd: &mut Command) -> Result<(Value, String)> {
    let output = cmd.output()?;
    let stderr = String::from_utf8(output.stderr)?;
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    Ok((serde_json::from_slice(&output.stdout)?, stderr))
}

fn percentiles(row: &Value, suffix: &str) -> Result<()> {
    let mut previous = 0.0;
    for rank in ["p50", "p95", "p99", "max"] {
        let value = row[format!("{rank}_{suffix}")]
            .as_f64()
            .ok_or("missing latency")?;
        assert!(value.is_finite() && value >= previous);
        previous = value;
    }
    Ok(())
}

#[test]
fn heavy_gate_reports_percentiles_and_removes_the_temporary_database() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let output = Command::new(env!("CARGO_BIN_EXE_seed_heavy_db"))
        .env("TMP", dir.path())
        .env("TEMP", dir.path())
        .env("TMPDIR", dir.path())
        .args(["check", "--markdown", "--p99-us", "60000000"])
        .output()?;
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8(output.stderr)?
    );
    assert!(fs::read_dir(dir.path())?.next().is_none());
    let table = String::from_utf8(output.stdout)?;
    assert!(table.contains("HeavyDB-v1") && table.contains("recent 50 of 2000"));
    assert!(table.contains("| P50 µs | P95 µs | P99 µs |"));
    let row = table
        .trim_end()
        .lines()
        .last()
        .ok_or("missing latency summary")?;
    let cells: Vec<_> = row.trim_matches('|').split('|').map(str::trim).collect();
    assert_eq!(cells.len(), 6);
    assert_eq!(cells[0], "1000");
    let times = cells[1..=3]
        .iter()
        .map(|s| s.parse::<f64>())
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert!(times[0] > 0.0 && times.is_sorted());
    assert_eq!(&cells[4..], ["60000000", "PASS"]);
    Ok(())
}

#[test]
fn fts5_uneven_sessions_and_miss_are_exact() -> Result<()> {
    let (data, _) = report(example("seed_heavy_db", "bench_fts5").args([
        "--sessions",
        "3",
        "--turns",
        "8",
        "--samples",
        "3",
    ]))?;
    assert_eq!(data["dataset"], "desktop-fts5-v1");
    assert_eq!(data["sessions"], 3);
    assert_eq!(data["turns"], 8);
    assert_eq!(data["samples_per_query"], 3);
    assert_eq!(data["warmups_per_query"], 1);
    for field in ["build_us", "db_bytes", "wal_bytes", "checkpointed_db_bytes"] {
        assert!(data[field].as_u64().is_some_and(|n| n > 0), "{field}");
    }
    assert!(
        data["indexed_turns_per_second"]
            .as_f64()
            .is_some_and(|n| n > 0.0)
    );
    let queries = data["queries"].as_array().ok_or("missing queries")?;
    assert_eq!(queries.len(), 4);
    for (row, (kind, phrase, hits)) in queries.iter().zip([
        ("chinese", "跨页检索", 3),
        ("english", "rolling checkpoint", 3),
        ("identifier", "rebuild_index", 3),
        ("miss", "不存在的记录", 0),
    ]) {
        assert_eq!(row["kind"], kind);
        assert_eq!(row["query"], phrase);
        assert_eq!(row["hits"], hits);
        assert_eq!(row["consistent"], true);
        percentiles(row, "us")?;
    }
    Ok(())
}

#[test]
fn sse_real_decoder_verifies_all_packet_sizes_and_excludes_warmup() -> Result<()> {
    let (data, table) = report(example("seed_heavy_db", "bench_sse").args(["--iterations", "2"]))?;
    assert_eq!(data["dataset"], "byok-sse-v1");
    assert_eq!(data["iterations"], 2);
    assert_eq!(data["warmups"], 1);
    assert!(table.contains("MB/s") && table.contains("events/s") && table.contains("P99 us"));
    let rows = data["results"].as_array().ok_or("missing results")?;
    assert_eq!(rows.len(), 12);
    // 16 thinking + 48 text + final usage + tool round + finish.
    // Anthropic additionally emits starting usage. Wire frames differ from events.
    for (name, bytes, frames, events) in [
        ("openai_chat", 6151, 68, 67),
        ("openai_responses", 9751, 69, 67),
        ("anthropic", 11329, 75, 68),
        ("gemini", 6971, 65, 67),
    ] {
        for packet in [37, 128, 1024] {
            let row = rows
                .iter()
                .find(|r| r["protocol"] == name && r["packet_bytes"] == packet)
                .ok_or("missing protocol/packet combination")?;
            assert!(table.lines().any(|line| {
                line.split_whitespace()
                    .take(2)
                    .eq([name, &packet.to_string()])
            }));
            assert_eq!(row["bytes"], bytes * 2);
            assert_eq!(row["frame_samples"], frames * 2);
            assert_eq!(row["events"], events * 2);
            assert_eq!(row["verified"], true);
            for field in [
                "utf8_splits_per_stream",
                "crlf_splits_per_stream",
                "elapsed_us",
            ] {
                assert!(row[field].as_u64().is_some_and(|n| n > 0), "{field}");
            }
            // elapsed_us truncates fractional microseconds. Check units against
            // that interval without setting a machine-dependent speed threshold.
            let us = row["elapsed_us"].as_f64().ok_or("missing duration")?;
            for (field, total) in [
                ("mb_per_second", bytes as f64 * 2.0),
                ("events_per_second", events as f64 * 2e6),
            ] {
                let rate = row[field].as_f64().ok_or("missing throughput")?;
                assert!(rate >= total / (us + 1.0) && rate <= total / us * (1.0 + 1e-12));
            }
            percentiles(row, "frame_us")?;
        }
    }
    Ok(())
}

#[test]
fn overlap_cli_requires_all_operations_inside_real_emission() -> Result<()> {
    let dir = fixture()?;
    let file = |name| dir.path().join(name);
    fs::write(file("flood-half"), "")?;
    let header = "pid,emit_start_us,half_us,emit_end_us";
    fs::write(
        file("flood-rows.csv"),
        format!("{header}\r\n11,100,150,200\r\n"),
    )?;
    fs::write(
        file("flood-conpty.csv"),
        "pid,child_pid,vt_bytes,eof_us,marker_us\n22,11,10900000,210,220\n",
    )?;
    let mut cmd = example("pty_flood", "verify_overlap");
    cmd.arg(dir.path());
    let (data, _) = report(cmd.args(["100", "150", "140", "200"]))?;
    assert_eq!(
        data,
        json!({
            "producer_pid":11, "relay_pid":22, "vt_bytes":10900000, "lines":100000,
            "emit_start_us":100, "half_us":150, "emit_end_us":200, "eof_us":210, "marker_us":220,
            "operations":[
                {"start_us":100,"end_us":150,"overlap_us":50,"contained":true},
                {"start_us":140,"end_us":200,"overlap_us":60,"contained":true}
            ], "all_contained":true
        })
    );
    let partial = cmd.args(["190", "210", "200", "220"]).output()?;
    assert!(!partial.status.success());
    let data: Value = serde_json::from_slice(&partial.stdout)?;
    assert_eq!(data["all_contained"], false);
    assert_eq!(data["operations"][2]["overlap_us"], 10);
    assert_eq!(data["operations"][3]["overlap_us"], 0);
    assert_eq!(data["operations"][3]["contained"], false);
    // A missing marker or a second row cannot serve as evidence for this run.
    let check = || {
        example("pty_flood", "verify_overlap")
            .arg(dir.path())
            .args(["100", "150"])
            .output()
    };
    fs::write(
        file("flood-rows.csv"),
        format!("{header}\n11,100,150,200\n11,100,150,200\n"),
    )?;
    let duplicate = check()?;
    assert!(!duplicate.status.success() && duplicate.stdout.is_empty());
    fs::write(
        file("flood-rows.csv"),
        format!("{header}\n11,100,150,200\n"),
    )?;
    fs::remove_file(file("flood-half"))?;
    let missing = check()?;
    assert!(!missing.status.success() && missing.stdout.is_empty());
    dir.close()?;
    Ok(())
}

// Check the producer and the ConPTY relay independently of the desktop. Only
// read the last 512 bytes of the anonymous capture, never dump terminal output.
#[cfg(windows)]
#[test]
fn review_fixture_correlates_real_tail_with_recorded_eof() -> Result<()> {
    use std::{
        io::{Read, Seek, SeekFrom},
        process::Stdio,
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    let built = cargo("build", "pty_flood", "flint-review")
        .arg("--message-format=json")
        .output()?;
    assert!(built.status.success(), "review fixture build failed");
    let mut image = None;
    for line in std::str::from_utf8(&built.stdout)?.lines() {
        let item: Value = serde_json::from_str(line)?;
        if item["reason"] == "compiler-artifact" && item["target"]["name"] == "flint-review" {
            image = item["executable"].as_str().map(std::path::PathBuf::from);
        }
    }
    let dir = fixture()?;
    let root = dir.path();
    let adapter = root.join("flint-review.exe");
    fs::copy(image.ok_or("missing review fixture")?, &adapter)?;
    for flag in ["isolated-fixture", "flood", "child-lock"] {
        fs::File::create_new(root.join(flag))?;
    }
    let tree = root.join("tree");
    fs::create_dir(&tree)?;
    fs::File::create_new(tree.join(".git"))?;
    fs::write(tree.join("AGENTS.md"), "当前规则")?;
    fs::write(tree.join("src.txt"), "base\n")?;
    fs::write(tree.join(".gitignore"), "generated/\n")?;
    let mut capture = tempfile::tempfile_in(root)?;
    let mut child = Command::new(adapter)
        .current_dir(root)
        .env_clear()
        .arg(tree)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(capture.try_clone()?)
        .spawn()?;
    let start = Instant::now();
    let half = root.join("flood-half");
    let mut operation = None;
    while child.try_wait()?.is_none() {
        if start.elapsed() > Duration::from_secs(60) {
            child.kill()?;
            child.wait()?;
            return Err("review fixture timed out".into());
        }
        if operation.is_none() && half.try_exists()? {
            // Independently time one local read, without pausing the producer.
            let begin = SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros();
            let mut content = [0; 5];
            fs::File::open(root.join("tree/src.txt"))?.read_exact(&mut content)?;
            let end = SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros();
            assert_eq!(&content, b"base\n");
            operation = Some((begin, end));
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(child.wait()?.success());
    let bytes = capture.metadata()?.len();
    capture.seek(SeekFrom::End(-512))?;
    let mut tail = [0; 512];
    capture.read_exact(&mut tail)?;
    drop(capture);
    let marker = b"\nflood-eof\n";
    let rows = tail.strip_suffix(marker).ok_or("missing EOF marker")?;
    assert!(rows.windows(10).any(|w| w == b"end-099999"));
    let (begin, end) = operation.ok_or("missed live midpoint")?;
    let (data, _) = report(
        example("pty_flood", "verify_overlap")
            .arg(root)
            .args([begin.to_string(), end.to_string()]),
    )?;
    assert!(u128::from(data["half_us"].as_u64().ok_or("missing midpoint")?) <= begin);
    assert_eq!(
        data["operations"][0]["overlap_us"],
        u64::try_from(end - begin)?
    );
    assert_eq!(data["relay_pid"], child.id());
    assert_eq!(data["vt_bytes"], bytes - marker.len() as u64);
    assert_eq!(data["all_contained"], true);
    eprintln!("ConPTY fixture: {data}");
    dir.close()?;
    Ok(())
}
