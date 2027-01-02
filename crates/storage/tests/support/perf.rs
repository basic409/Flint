//! Shared by storage and the local daemon benchmark. No downloads or user data.
use flint_protocol::ArtifactKind;
use flint_storage::{Artifact, History, StoredText};
use rusqlite::Connection;
use std::{hint::black_box, path::Path, time::Instant};

pub type Test = Result<(), Box<dyn std::error::Error>>;
pub const CHAT: &str = "chat-1";
pub const BLOB_BYTES: usize = 2 * 1024 * 1024;

pub fn seed(root: &Path) -> Test {
    let mut history = History::open(root)?;
    let db = Connection::open(root.join("history.sqlite3"))?;
    // Import before desktop initialization so the real FTS migration indexes
    // all 5,000 pairs. One long chat exercises deep cursors, the rest are short.
    db.execute_batch(
        "PRAGMA foreign_keys=ON;
         BEGIN;
         CREATE TABLE desktop_sessions (id INTEGER PRIMARY KEY) STRICT;
         WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<500)
         INSERT INTO desktop_sessions SELECT i FROM n;
         WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<500)
         INSERT INTO turns
            SELECT 'chat-'||id,i,'question '||i,printf('%0256d',i)
            FROM desktop_sessions JOIN n ON i<=CASE WHEN id=1 THEN 500 WHEN id<=10 THEN 10 ELSE 9 END;
         INSERT INTO usage_snapshots(request_id,session_id,task_id,turn_no,snapshot_json,recorded_at_ms)
            SELECT session_id||':'||turn_no,session_id,'task-'||turn_no,turn_no,
                json_object('request_id',session_id||':'||turn_no,'provider','local','model','fixture',
                  'role','Executor','confidence','Reported','cost',json_object(
                    'confidence','Estimated','source','fixture','price_version','1',
                    'currency','USD','display_currency','USD','exchange_rate','1','multiplier','1',
                    'original_cost',printf('0.%06d',turn_no),'display_cost',printf('0.%06d',turn_no))),
                unixepoch('now','start of day')*1000 + CASE WHEN turn_no=1 THEN 1 ELSE -1 END
            FROM turns;
         INSERT INTO ask_requests
            SELECT session_id,turn_no,request_id,'answered',1,2,'turn-'||turn_no,task_id FROM usage_snapshots;
         INSERT INTO session_events
            SELECT session_id,turn_no,turn_no,turn_no,json_object('type','TextDelta','text',assistant_text) FROM turns;
         INSERT INTO permission_requests(request_id,session_id,task_id,turn_id,operation_fingerprint,
              operation,target,arguments_json,impact,risk,created_at_ms,expires_at_ms,state,resolved_at_ms)
            SELECT request_id,session_id,stream_task,stream_turn,zeroblob(32),
                'git_commit','file','[]','write','local',1,3,'denied',2 FROM ask_requests;
         INSERT INTO stop_hook_runs
            SELECT request_id,session_id,stream_task,stream_turn,'passed',1,2 FROM ask_requests;
         INSERT INTO stop_hook_checks
            SELECT run_id,0,'test','fixture','[]','passed',1,2,0,'ok' FROM stop_hook_runs;
         COMMIT;",
    )?;
    history.init_desktop()?;
    db.execute_batch(
        "BEGIN;
         INSERT INTO desktop_workspaces(id,name,root_path)
            SELECT id,'project-'||id,'root-'||id FROM desktop_sessions WHERE id<=32;
         INSERT INTO desktop_cli(workspace_id,directory,digest)
            SELECT id,'cli-'||id,zeroblob(32) FROM desktop_workspaces WHERE id%2=0;
         UPDATE desktop_sessions SET pinned=1 WHERE id=1;
         WITH paths(name) AS (VALUES('a.rs'),('b.rs'))
         INSERT INTO snapshots
            SELECT request_id||':'||name,session_id,stream_task,stream_turn,zeroblob(32),turn_no
            FROM ask_requests CROSS JOIN paths;
         INSERT INTO snapshot_files
            SELECT snapshot_id,0,substr(snapshot_id,-4),0,0,0,X'',NULL FROM snapshots;
         INSERT INTO desktop_changes
            SELECT session_id,turn_no,path,snapshot_id,snapshot_id,NULL,'diff-snapshot-'||snapshot_id,1
            FROM snapshots JOIN snapshot_files USING(snapshot_id)
            JOIN ask_requests USING(session_id) WHERE turn_id=stream_turn;
         INSERT INTO artifacts
            SELECT session_id,turn_no,diff_id,'diff',4,'diff',NULL,NULL FROM desktop_changes;
         COMMIT;",
    )?;
    let body = history.blobs().put_text([Ok("x".repeat(BLOB_BYTES))])?;
    assert!(matches!(body, StoredText::External { .. }));
    let batch = history.begin()?;
    batch.add_artifact(
        CHAT,
        500,
        &Artifact {
            call_id: "large".into(),
            kind: ArtifactKind::Tool,
            body,
        },
    )?;
    batch.commit()?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM turns", [], |r| r.get::<_, u32>(0))?,
        5000
    );
    assert!(
        db.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none()
    );
    Ok(())
}

// Nearest-rank percentiles. Exclude setup, teardown and output from the clock.
pub fn measure<T>(label: &str, samples: usize, mut run: impl FnMut() -> T) {
    for _ in 0..5 {
        black_box(run());
    }
    let mut times = Vec::with_capacity(samples);
    for _ in 0..samples {
        let started = Instant::now();
        let result = black_box(run());
        times.push(started.elapsed());
        drop(result);
    }
    times.sort_unstable();
    let ms = |p: usize| times[(samples * p).div_ceil(100) - 1].as_secs_f64() * 1000.0;
    println!(
        "{label} n={samples} p50={:.4}ms p95={:.4}ms",
        ms(50),
        ms(95)
    );
}
