//! Deterministic HeavyDB-v1 builder. Never opens an existing destination for writing.
#[path = "../../gate.rs"]
mod gate;
mod latency;
mod verify;

use flint_storage::{Artifact, ArtifactKind, History};
use std::{env, error::Error, fmt::Write as _, fs, path::Path, process::ExitCode};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const VERSION: &str = "HeavyDB-v1";
const SESSION: &str = "heavy-v1";
const DB: &str = "history.sqlite3";
const MANIFEST: &str = "manifest.json";
const TURNS: u32 = 2_000;
const TOOL_BYTES: u64 = 50_000_000;
const DEFAULT_SEED: u64 = 42;

fn main() -> Result<ExitCode> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let report = match args.as_slice() {
        [cmd, options @ ..] if cmd == "check" || cmd == "--check" => {
            return latency::check(options, cmd == "--check");
        }
        [json, cmd, options @ ..] if json == "--json" && cmd == "--check" => {
            return latency::check(&[&args[..1], options].concat(), true);
        }
        [cmd, root] if cmd == "generate" => generate(root.as_ref(), DEFAULT_SEED)?,
        [cmd, root, seed] if cmd == "generate" => generate(
            root.as_ref(),
            seed.to_str().ok_or("seed must be a u64")?.parse()?,
        )?,
        [cmd, root] if cmd == "verify" => verify::check(root.as_ref())?,
        _ => {
            return Err(
                "usage: seed_heavy_db generate <new-directory> [seed] | verify <directory> | (--check | check) [--markdown | --json] [--p99-us N]".into(),
            );
        }
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(ExitCode::SUCCESS)
}

fn generate(root: &Path, seed: u64) -> Result<verify::Manifest> {
    if let Some(parent) = root.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir(root)?;
    let mut db = History::open(root)?;
    let mut artifacts = Vec::with_capacity(51);
    for index in 1..=50 {
        let turn = index * 40;
        let body = db.blobs().put_text(diff_lines(seed, index).map(Ok))?;
        artifacts.push((
            turn,
            Artifact {
                call_id: format!("diff-{turn}"),
                kind: ArtifactKind::Diff,
                body,
            },
        ));
    }
    // Each line has exactly 499 ASCII bytes and one LF, without constructing a 50MB string.
    let log = (0..100_000_u32).map(|i| {
        let mut line = format!("{seed:016x} {i:06} INFO ");
        for shard in 0..10_u32 {
            let elapsed = i.wrapping_mul(7919).wrapping_add(shard);
            let bytes = elapsed.wrapping_mul(65537);
            write!(
                line,
                " shard={shard} elapsed_us={elapsed:010} bytes={bytes:010}"
            )
            .expect("writing to a String is infallible");
        }
        line.push('\n');
        line
    });
    let body = db.blobs().put_text(log.map(Ok))?;
    artifacts.push((
        TURNS - 1,
        Artifact {
            call_id: format!("tool-{}", TURNS - 1),
            kind: ArtifactKind::Tool,
            body,
        },
    ));
    let tx = db.begin()?;
    for n in 1..=TURNS {
        let user = format!("第 {n} 轮：复核工作区 模块-{n:04} 的变更，种子 {seed}。");
        let mut reply = format!("检查第 {n} 个模块的输入、边界条件和回归结果。\n");
        if n.is_multiple_of(4) {
            reply.push_str(&format!("\n```rust\nfn step_{n}(value: u64) -> u64 {{\n    value.wrapping_add({seed})\n}}\n```\n"));
        }
        tx.add_turn(SESSION, n, &user, &reply)?;
    }
    for (number, artifact) in &artifacts {
        tx.add_artifact(SESSION, *number, artifact)?;
    }
    tx.commit()?;
    drop(db);

    let manifest = verify::inspect(root, seed)?;
    let mut output = fs::File::create_new(root.join(MANIFEST))?;
    serde_json::to_writer_pretty(&mut output, &manifest)?;
    output.sync_all()?;
    Ok(manifest)
}

fn diff_lines(seed: u64, index: u32) -> impl Iterator<Item = String> {
    let name = format!("src/模块_{index:02}.rs");
    [
        format!("--- a/{name}\n"),
        format!("+++ b/{name}\n"),
        "@@ -1,4096 +1,4096 @@\n".to_owned(),
    ]
    .into_iter()
    .chain((1..=4096).flat_map(move |line| {
        [
            format!("-const N_{line}: u64 = {line};\n"),
            format!("+const N_{line}: u64 = {seed}u64.wrapping_add({line});\n"),
        ]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::io::Write;

    #[test]
    fn roundtrip_in_chinese_path_is_reproducible_and_detects_modified_bytes() -> Result<()> {
        let work = tempfile::tempdir()?;
        let a = work.path().join("压测 库 A");
        let b = work.path().join("压测 库 B");
        let first = generate(&a, DEFAULT_SEED)?;
        assert_eq!(first, verify::check(&a)?);
        assert_eq!(first, generate(&b, DEFAULT_SEED)?);
        assert!(
            generate(&a, 123).is_err(),
            "must refuse an existing destination"
        );
        assert_eq!(first, verify::check(&a)?);

        let db = Connection::open(a.join(DB))?;
        let schema_version: u32 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        assert_eq!(schema_version, 11, "new HeavyDB data must use schema v11");
        let hash: String = db.query_row(
            "SELECT blob_hash FROM artifacts WHERE kind='tool'",
            [],
            |row| row.get(0),
        )?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(a.join("blobs").join(hash))?;
        file.write_all(b"!")?;
        file.sync_all()?;
        let err = verify::check(&a).expect_err("same-size data corruption must be detected");
        assert!(err.to_string().contains("Blob hash mismatch"), "{err}");
        Ok(())
    }

    #[test]
    fn verification_never_creates_a_missing_database() -> Result<()> {
        let work = tempfile::tempdir()?;
        assert!(verify::inspect(work.path(), DEFAULT_SEED).is_err());
        assert!(!work.path().join(DB).exists());
        Ok(())
    }
}
