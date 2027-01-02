#[path = "native_tools/effects.rs"]
mod effects;

use flint_core::{
    NativeToolCancellationToken, NativeToolContext, NativeToolError, NativeToolResult, NativeTools,
    PermissionReason,
};
use flint_protocol::AgentMode;
use flint_storage::{History, PermissionRequestState};
use std::{
    error::Error,
    fs,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn context<'a>(
    mode: AgentMode,
    plan_approved: bool,
    approval_request_id: Option<&'a str>,
    now_ms: u64,
) -> NativeToolContext<'a> {
    NativeToolContext {
        session_id: "session-1",
        task_id: "task-1",
        turn_id: "turn-1",
        call_id: "call-1",
        mode,
        plan_approved,
        approved_plan_scope: &[],
        can_intercept_effects: true,
        approval_request_id,
        now_ms,
        deadline: Instant::now() + Duration::from_secs(30),
        cancellation: NativeToolCancellationToken::default(),
    }
}

fn tools(workspace: &Path, store: &Path) -> TestResult<NativeTools> {
    Ok(NativeTools::open(workspace, History::open(store)?)?)
}

#[test]
fn sandbox_write_persists_snapshot_before_changing_the_file() -> TestResult {
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("workspace");
    let store = temp.path().join("history");
    fs::create_dir(&workspace)?;
    let target = workspace.join("new.txt");
    let mut native_tools = tools(&workspace, &store)?;
    let result = native_tools.write_file(
        &context(AgentMode::SandboxAuto, false, None, 100),
        Path::new("new.txt"),
        b"new contents",
    )?;
    let snapshot_id = match result {
        NativeToolResult::Completed {
            snapshot_id: Some(snapshot_id),
            ..
        } => snapshot_id,
        _ => return Err(std::io::Error::other("write did not complete with a snapshot").into()),
    };
    assert_eq!(fs::read(&target)?, b"new contents");

    let history = History::open(&store)?;
    let snapshot = history
        .snapshot(&snapshot_id)?
        .ok_or_else(|| std::io::Error::other("write snapshot was not persisted"))?;
    assert_eq!(snapshot.files.len(), 1);
    assert!(!snapshot.files[0].existed);
    Ok(())
}

#[test]
fn outside_read_requires_one_shot_approval_with_exact_parameters() -> TestResult {
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("workspace");
    let outside = temp.path().join("outside.txt");
    let store = temp.path().join("history");
    fs::create_dir(&workspace)?;
    fs::write(&outside, "fixture contents")?;
    let mut native_tools = tools(&workspace, &store)?;
    let request = match native_tools.read_file(
        &context(AgentMode::Ask, false, None, 100),
        &outside,
        0,
        64,
    )? {
        NativeToolResult::AwaitingApproval { request, reason } => {
            assert_eq!(reason, PermissionReason::OutsideWorkspace);
            request
        }
        _ => return Err(std::io::Error::other("outside read did not request approval").into()),
    };
    assert_eq!(request.operation, "read_file");
    assert_eq!(
        request.target,
        fs::canonicalize(&outside)?.display().to_string()
    );
    assert_eq!(request.arguments, ["offset=0", "max_bytes=64"]);

    let mut history = History::open(&store)?;
    assert!(history.reply_permission_request(
        &request.request_id,
        "session-1",
        "task-1",
        true,
        120,
    )?);
    let result = native_tools.read_file(
        &context(AgentMode::Ask, false, Some(&request.request_id), 130),
        &outside,
        0,
        64,
    )?;
    assert!(matches!(
        result,
        NativeToolResult::Completed { ref output, snapshot_id: None }
            if output == "fixture contents"
    ));
    assert_eq!(
        history
            .permission_request(&request.request_id)?
            .ok_or_else(|| std::io::Error::other("approval request disappeared"))?
            .state,
        PermissionRequestState::Consumed
    );

    let repeated = native_tools.read_file(
        &context(AgentMode::Ask, false, Some(&request.request_id), 140),
        &outside,
        0,
        64,
    )?;
    assert!(matches!(
        repeated,
        NativeToolResult::Denied {
            reason: PermissionReason::ApprovalRejected
        }
    ));
    Ok(())
}

#[test]
fn outside_writes_are_denied_before_creating_a_file() -> TestResult {
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("workspace");
    let outside = temp.path().join("outside.txt");
    let store = temp.path().join("history");
    fs::create_dir(&workspace)?;
    let mut native_tools = tools(&workspace, &store)?;
    let result = native_tools.write_file(
        &context(AgentMode::SandboxAuto, false, None, 100),
        &outside,
        b"must not be written",
    )?;
    assert!(matches!(
        result,
        NativeToolResult::Denied {
            reason: PermissionReason::OutsideWorkspace
        }
    ));
    assert!(!outside.exists());
    Ok(())
}

#[test]
fn delete_consumes_approval_after_persisting_the_original_file() -> TestResult {
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("workspace");
    let store = temp.path().join("history");
    fs::create_dir(&workspace)?;
    let target = workspace.join("victim.txt");
    fs::write(&target, b"original")?;
    let mut native_tools = tools(&workspace, &store)?;
    let request = match native_tools.delete_file(
        &context(AgentMode::SandboxAuto, false, None, 100),
        Path::new("victim.txt"),
    )? {
        NativeToolResult::AwaitingApproval { request, reason } => {
            assert_eq!(reason, PermissionReason::DestructiveOperation);
            request
        }
        _ => return Err(std::io::Error::other("delete did not request approval").into()),
    };

    let mut history = History::open(&store)?;
    assert!(history.reply_permission_request(
        &request.request_id,
        "session-1",
        "task-1",
        true,
        120,
    )?);
    let result = native_tools.delete_file(
        &context(
            AgentMode::SandboxAuto,
            false,
            Some(&request.request_id),
            130,
        ),
        Path::new("victim.txt"),
    )?;
    let snapshot_id = match result {
        NativeToolResult::Completed {
            snapshot_id: Some(snapshot_id),
            ..
        } => snapshot_id,
        _ => return Err(std::io::Error::other("delete did not complete with a snapshot").into()),
    };
    assert!(!target.exists());
    let snapshot = history
        .snapshot(&snapshot_id)?
        .ok_or_else(|| std::io::Error::other("delete snapshot was not persisted"))?;
    assert_eq!(
        snapshot.files[0].content,
        flint_storage::StoredBytes::Inline(b"original".to_vec())
    );
    assert_eq!(
        history
            .permission_request(&request.request_id)?
            .ok_or_else(|| std::io::Error::other("approval request disappeared"))?
            .state,
        PermissionRequestState::Consumed
    );
    Ok(())
}

#[test]
fn changed_file_invalidates_an_approved_delete() -> TestResult {
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("workspace");
    let store = temp.path().join("history");
    fs::create_dir(&workspace)?;
    let target = workspace.join("victim.txt");
    fs::write(&target, b"original")?;
    let mut native_tools = tools(&workspace, &store)?;
    let request = match native_tools.delete_file(
        &context(AgentMode::SandboxAuto, false, None, 100),
        Path::new("victim.txt"),
    )? {
        NativeToolResult::AwaitingApproval { request, .. } => request,
        _ => return Err(std::io::Error::other("delete did not request approval").into()),
    };
    let mut history = History::open(&store)?;
    assert!(history.reply_permission_request(
        &request.request_id,
        "session-1",
        "task-1",
        true,
        120,
    )?);
    fs::write(&target, b"changed")?;

    let result = native_tools.delete_file(
        &context(
            AgentMode::SandboxAuto,
            false,
            Some(&request.request_id),
            130,
        ),
        Path::new("victim.txt"),
    );
    assert!(matches!(result, Err(NativeToolError::ApprovalMismatch)));
    assert_eq!(fs::read(&target)?, b"changed");
    Ok(())
}

#[test]
fn cancelled_native_calls_stop_before_accessing_workspace_data() -> TestResult {
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("workspace");
    let store = temp.path().join("history");
    fs::create_dir(&workspace)?;
    let cancellation = NativeToolCancellationToken::default();
    cancellation.cancel();
    let context = NativeToolContext {
        session_id: "session-1",
        task_id: "task-1",
        turn_id: "turn-1",
        call_id: "call-1",
        mode: AgentMode::SandboxAuto,
        plan_approved: false,
        approved_plan_scope: &[],
        can_intercept_effects: true,
        approval_request_id: None,
        now_ms: 100,
        deadline: Instant::now() + Duration::from_secs(5),
        cancellation,
    };
    let mut native_tools = tools(&workspace, &store)?;
    assert!(matches!(
        native_tools.glob(&context, "**/*.rs"),
        Err(NativeToolError::Cancelled)
    ));
    let timed_out = NativeToolContext {
        session_id: "session-1",
        task_id: "task-1",
        turn_id: "turn-1",
        call_id: "call-2",
        mode: AgentMode::SandboxAuto,
        plan_approved: false,
        approved_plan_scope: &[],
        can_intercept_effects: true,
        approval_request_id: None,
        now_ms: 100,
        deadline: Instant::now() - Duration::from_millis(1),
        cancellation: NativeToolCancellationToken::default(),
    };
    assert!(matches!(
        native_tools.glob(&timed_out, "**/*.rs"),
        Err(NativeToolError::TimedOut)
    ));
    Ok(())
}

#[test]
fn workspace_hard_link_must_not_modify_an_external_file() -> TestResult {
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("work");
    fs::create_dir(&workspace)?;
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, b"original")?;
    fs::hard_link(&outside, workspace.join("linked.txt"))?;
    let mut tools = tools(&workspace, &temp.path().join("history"))?;
    let result = tools.write_file(
        &context(AgentMode::SandboxAuto, false, None, 100),
        Path::new("linked.txt"),
        b"changed",
    );
    assert_eq!(fs::read(outside)?, b"original");
    assert!(matches!(result, Err(NativeToolError::TargetChanged)));
    Ok(())
}

#[test]
fn unrelated_call_or_mode_cannot_consume_an_approved_delete() -> TestResult {
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("work");
    fs::create_dir(&workspace)?;
    let target = workspace.join("victim");
    fs::write(&target, b"original")?;
    let store = temp.path().join("history");
    let mut tools = tools(&workspace, &store)?;
    let NativeToolResult::AwaitingApproval { request, .. } =
        tools.delete_file(&context(AgentMode::SandboxAuto, false, None, 100), &target)?
    else {
        return Err("missing request".into());
    };
    let mut history = History::open(&store)?;
    assert!(history.reply_permission_request(
        &request.request_id,
        "session-1",
        "task-1",
        true,
        110
    )?);
    for (call, mode) in [
        ("call-2", AgentMode::SandboxAuto),
        ("call-1", AgentMode::Plan),
    ] {
        let mut ctx = context(
            mode,
            mode == AgentMode::Plan,
            Some(&request.request_id),
            120,
        );
        ctx.call_id = call;
        assert!(matches!(
            tools.delete_file(&ctx, &target),
            Err(NativeToolError::ApprovalMismatch)
        ));
        assert_eq!(fs::read(&target)?, b"original");
    }
    Ok(())
}

#[test]
fn read_lines_is_utf8_safe_and_reports_bounds_for_a_chinese_path() -> TestResult {
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("工作区");
    let store = temp.path().join("history");
    fs::create_dir(&workspace)?;
    fs::write(workspace.join("数据.txt"), "第一行\r\n第二行\r\n第三行\r\n")?;
    let mut native_tools = tools(&workspace, &store)?;
    let result = native_tools.read_lines(
        &context(AgentMode::Ask, false, None, 100),
        Path::new("数据.txt"),
        2,
        1,
    )?;
    let NativeToolResult::Completed { output, .. } = result else {
        return Err("read_lines did not complete".into());
    };
    assert!(output.starts_with("     2: 第二行\n"));
    assert!(output.contains("total_lines=3"));
    assert!(output.contains("start_line=2"));
    assert!(output.contains("truncated=true"));
    Ok(())
}

#[test]
fn discovery_respects_nested_ignores_without_changing_explicit_reads() -> TestResult {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("repo");
    fs::create_dir_all(root.join("src/lib"))?;
    fs::write(
        root.join(".gitignore"),
        "# comment\n/root.txt\n*.log\n**/cache/\nsrc/objects/**\nblocked/\n!blocked/file\n\\!secret\n",
    )?;
    fs::write(
        root.join("src/.gitignore"),
        "!keep.log\n/lib/*.txt\n!lib/show.txt\n",
    )?;
    for name in [
        "root.txt",
        "src/root.txt",
        "src/lib/hide.txt",
        "src/lib/show.txt",
        "src/keep.log",
        "src/drop.log",
        "src/lib/cache/file",
        "src/objects/hidden.bin",
        "blocked/file",
        "!secret",
        "node_modules/file",
        "target/file",
        "src/dist/file",
        "src/.venv/file",
        ".git/file",
    ] {
        let file = root.join(name);
        fs::create_dir_all(file.parent().ok_or("parent")?)?;
        fs::write(file, "marker")?;
    }
    let mut tools = tools(&root, &temp.path().join("store"))?;
    let ctx = context(AgentMode::Ask, false, None, 100);
    let output = |result| match result {
        NativeToolResult::Completed { output, .. } => output,
        other => panic!("unexpected tool result {other:?}"),
    };
    for text in [
        output(tools.glob(&ctx, "**/*")?),
        output(tools.list_dir(&ctx, Path::new("."), 4)?),
        output(tools.search(&ctx, Path::new("."), "marker")?),
        output(tools.search(&ctx, Path::new("src"), "marker")?),
    ] {
        for visible in ["show.txt", "keep.log", "root.txt"] {
            assert!(text.contains(visible), "{text}");
        }
        assert_eq!(text.matches("root.txt").count(), 1, "{text}");
        for hidden in [
            "hide.txt",
            "hidden.bin",
            "drop.log",
            "cache",
            "blocked",
            "!secret",
            "node_modules",
            "target",
            "dist",
            ".venv",
        ] {
            assert!(!text.contains(hidden), "{text}");
        }
    }
    assert!(output(tools.list_dir(&ctx, Path::new("blocked"), 1)?).is_empty());
    let file = Path::new("src/drop.log");
    assert!(output(tools.search(&ctx, file, "marker")?).is_empty());
    assert_eq!(output(tools.read_file(&ctx, file, 0, 20)?), "marker");
    assert!(output(tools.read_lines(&ctx, file, 1, 1)?).contains("marker"));
    assert!(
        tools
            .read_file(&ctx, Path::new(".git/file"), 0, 20)
            .is_err()
    );
    Ok(())
}

#[test]
fn list_dir_is_stable_and_excludes_git_metadata() -> TestResult {
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("workspace");
    let store = temp.path().join("history");
    fs::create_dir(&workspace)?;
    fs::create_dir(workspace.join("nested"))?;
    fs::create_dir(workspace.join(".git"))?;
    fs::write(workspace.join("b.txt"), "bb")?;
    fs::write(workspace.join("nested").join("a.txt"), "a")?;
    let mut native_tools = tools(&workspace, &store)?;
    let result = native_tools.list_dir(
        &context(AgentMode::Ask, false, None, 100),
        Path::new("."),
        2,
    )?;
    let NativeToolResult::Completed { output, .. } = result else {
        return Err("list_dir did not complete".into());
    };
    assert!(output.contains("dir\tnested\t"));
    assert!(output.contains("file\tb.txt\t2 bytes"));
    assert!(output.contains("file\tnested/a.txt\t1 bytes"));
    assert!(!output.contains(".git"));
    assert!(
        output.find("b.txt").expect("b.txt listing")
            < output.find("nested/a.txt").expect("nested listing")
    );
    Ok(())
}

#[test]
fn git_read_allows_only_fixed_read_operations_in_a_verified_worktree() -> TestResult {
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("repo");
    let store = temp.path().join("history");
    fs::create_dir(&workspace)?;
    let run = |args: &[&str]| -> TestResult {
        let status = Command::new("git")
            .args(args)
            .current_dir(&workspace)
            .status()?;
        if !status.success() {
            return Err(format!("git command failed: {args:?}").into());
        }
        Ok(())
    };
    run(&["init", "--quiet", "-b", "main"])?;
    fs::write(workspace.join("tracked.txt"), "committed\n")?;
    run(&["add", "tracked.txt"])?;
    run(&[
        "-c",
        "user.name=Flint Test",
        "-c",
        "user.email=flint-test@local.invalid",
        "commit",
        "--quiet",
        "-m",
        "initial",
    ])?;
    fs::write(workspace.join("tracked.txt"), "changed\n")?;
    let mut native_tools = tools(&workspace, &store)?;
    let status =
        native_tools.git_read(&context(AgentMode::Ask, false, None, 100), "status", None)?;
    let NativeToolResult::Completed { output, .. } = status else {
        return Err("git status did not complete".into());
    };
    assert!(output.contains("tracked.txt"));
    let diff = native_tools.git_read(
        &context(AgentMode::Ask, false, None, 110),
        "diff",
        Some(Path::new("tracked.txt")),
    )?;
    let NativeToolResult::Completed { output, .. } = diff else {
        return Err("git diff did not complete".into());
    };
    assert!(output.contains("+changed"));
    let log = native_tools.git_read(
        &context(AgentMode::Ask, false, None, 120),
        "log_recent",
        Some(Path::new("tracked.txt")),
    )?;
    let NativeToolResult::Completed { output, .. } = log else {
        return Err("git log did not complete".into());
    };
    assert!(output.contains("initial"));
    assert!(matches!(
        native_tools.git_read(&context(AgentMode::Ask, false, None, 130), "show", None,),
        Err(NativeToolError::InvalidInput(_))
    ));
    Ok(())
}

fn read_only(result: NativeToolResult) -> TestResult<String> {
    match result {
        NativeToolResult::Completed {
            output,
            snapshot_id: None,
        } => Ok(output),
        _ => Err("expected an L1 result without a snapshot or approval".into()),
    }
}

#[test]
fn outline_has_exact_symbols_and_levels_on_utf8_crlf_and_lf() -> TestResult {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("工作区");
    fs::create_dir(&root)?;
    let mut tools = tools(&root, &temp.path().join("history"))?;
    let ctx = context(AgentMode::Ask, false, None, 100);
    for (extensions, source, rows) in [
        (
            "rs",
            "pub mod 模块 {\npub struct Item;\nenum Choice {}\ntrait View {}\nimpl View for Item {\npub(crate) async fn 展示() { /* } */ }\n}\nconst MAX: u8 = 2;\ntype Id = u8;\nmacro_rules! build {}\n}",
            "1\tmod\t模块\t0\n2\tstruct\tItem\t1\n3\tenum\tChoice\t1\n4\ttrait\tView\t1\n5\timpl\tView for Item\t1\n6\tfn\t展示\t2\n8\tconst\tMAX\t1\n9\ttype\tId\t1\n10\tmacro_rules!\tbuild\t1\n",
        ),
        (
            "dart",
            "mixin M {}\nextension E on String {}\nenum Kind { one }\ntypedef F = void Function();\nclass Cat {\n  String name() => '猫';\n}\nvoid top() {}",
            "1\tmixin\tM\t0\n2\textension\tE\t0\n3\tenum\tKind\t0\n4\ttypedef\tF\t0\n5\tclass\tCat\t0\n6\tfunction\tname\t1\n8\tfunction\ttop\t0\n",
        ),
        (
            "ts tsx",
            "export interface I {}\ntype Id = string;\nexport const enum Color {}\nexport default class A {}",
            "1\tinterface\tI\t0\n2\ttype\tId\t0\n3\tenum\tColor\t0\n4\tclass\tA\t0\n",
        ),
        (
            "js jsx mjs",
            "export const value = 3;\nconst hidden = 1;\nexport async function go() {}\n// class Hidden {}",
            "1\tconst\tvalue\t0\n3\tfunction\tgo\t0\n",
        ),
        (
            "py",
            "class 猫:\n\tasync def run(self):\n\t\tdef inner(): pass\n\tdef play(self): pass\ndef top(): pass",
            "1\tclass\t猫\t0\n2\tasync def\trun\t1\n3\tdef\tinner\t2\n4\tdef\tplay\t1\n5\tdef\ttop\t0\n",
        ),
        (
            "cc cpp hpp",
            "namespace api {\nclass C {};\nstruct X {};\nenum class Kind {};\nint sum(int x)\n{\n  if (x) { return x; }\n}\n}",
            "1\tnamespace\tapi\t0\n2\tclass\tC\t1\n3\tstruct\tX\t1\n4\tenum\tKind\t1\n5\tfunction\tsum\t1\n",
        ),
        (
            "c h",
            "int decl(void);\nint run(void) { return 0; }",
            "2\tfunction\trun\t0\n",
        ),
        (
            "md",
            "# 标题 #\n## 二\n~~~md\n# hidden\n~~~\n### 三\n#### 四\n##### hidden",
            "1\theading\t标题\t0\n2\theading\t二\t1\n6\theading\t三\t2\n7\theading\t四\t3\n",
        ),
        (
            "go",
            "package server\ntype Box[T any] struct {\n  Name string\n}\ntype Sender interface {\n  Send()\n}\nconst (\n  Ready = iota\n  Done\n)\nvar (\n  active = true\n)\nconst Port = 80\nvar host string\nfunc (b *Box[T]) Send() {\n  var local string\n}\nfunc main() {}",
            "1\tpackage\tserver\t0\n2\tstruct\tBox\t0\n5\tinterface\tSender\t0\n9\tconst\tReady\t0\n10\tconst\tDone\t0\n13\tvar\tactive\t0\n15\tconst\tPort\t0\n16\tvar\thost\t0\n17\tfunc\tSend\t0\n20\tfunc\tmain\t0\n",
        ),
        (
            "go",
            "var (\n  client = newClient(\n    config,\n  )\n  ready = true\n)\nfunc start() {}",
            "2\tvar\tclient\t0\n5\tvar\tready\t0\n7\tfunc\tstart\t0\n",
        ),
        (
            "java",
            "public final class Box<T>\n{\n  Box(T value) {\n    this.set(value);\n    if (ready()) run();\n  }\n  @Override public String toString() { return \"}\"; }\n  private <R> List<R> map(\n      R item) { return List.of(item); }\n  public interface View {\n    void show();\n  }\n  enum Mode { A, B }\n  public record Row(int id) {}\n}",
            "1\tclass\tBox\t0\n3\tconstructor\tBox\t1\n7\tmethod\ttoString\t1\n8\tmethod\tmap\t1\n10\tinterface\tView\t1\n11\tmethod\tshow\t2\n13\tenum\tMode\t1\n14\trecord\tRow\t1\n",
        ),
        (
            "kt kts",
            "sealed class Result {\n  data class Row(val id: Int) : Result()\n  object Empty : Result()\n}\nenum class Mode { A }\n@JvmInline value class Id(val n: Int)\ninterface View {\n  fun show()\n}\nclass Client {\n  companion object Factory {\n    @JvmStatic fun build() = Client()\n  }\n}\ninternal suspend fun <T> List<T>.send() {}",
            "1\tclass\tResult\t0\n2\tclass\tRow\t1\n3\tobject\tEmpty\t1\n5\tclass\tMode\t0\n6\tclass\tId\t0\n7\tinterface\tView\t0\n8\tfun\tshow\t1\n10\tclass\tClient\t0\n11\tobject\tFactory\t1\n12\tfun\tbuild\t2\n15\tfun\tsend\t0\n",
        ),
        (
            "cs",
            "namespace App.Core {\npublic partial class Box\n{\n  [Required] public string Name { get; init; }\n  public int Count\n  {\n    get { return 1; }\n  }\n  public int Size => Count;\n  public async Task<T> Load<T>() {\n    return await Read<T>();\n  }\n}\ninternal readonly struct Point {}\npublic record struct Pair(int X, int Y);\ninterface IView {\n  void Show();\n}\nenum Mode { A }\n}",
            "1\tnamespace\tApp.Core\t0\n2\tclass\tBox\t1\n4\tproperty\tName\t2\n5\tproperty\tCount\t2\n9\tproperty\tSize\t2\n10\tmethod\tLoad\t2\n14\tstruct\tPoint\t1\n15\trecord\tPair\t1\n16\tinterface\tIView\t1\n17\tmethod\tShow\t2\n19\tenum\tMode\t1\n",
        ),
        (
            "swift",
            "@MainActor public final class Screen {\n  class func render() {}\n}\nstruct Point {}\nindirect enum Tree {}\nprotocol View {\n  func draw()\n}\nactor Store {}\npublic extension App.Screen {\n  static func build() -> Screen { Screen() }\n}",
            "1\tclass\tScreen\t0\n2\tfunc\trender\t1\n4\tstruct\tPoint\t0\n5\tenum\tTree\t0\n6\tprotocol\tView\t0\n7\tfunc\tdraw\t1\n9\tactor\tStore\t0\n10\textension\tApp.Screen\t0\n11\tfunc\tbuild\t1\n",
        ),
        (
            "sh bash zsh",
            "#!/bin/sh\nbuild() {\n  echo \"}\" # }\n  function log-item { echo ok; }\n}\nfunction deploy\n{\n  echo done\n}\nclean () { :; }",
            "2\tfunction\tbuild\t0\n4\tfunction\tlog-item\t1\n6\tfunction\tdeploy\t0\n10\tfunction\tclean\t0\n",
        ),
        (
            "sh bash zsh",
            "outer()\n{\ncat <<EOF\nfake() {\nEOF\ninner() { :; }\n}\nfunction finish() { :; }",
            "1\tfunction\touter\t0\n6\tfunction\tinner\t1\n8\tfunction\tfinish\t0\n",
        ),
        (
            "go",
            "type Srv struct {}\nfunc (s *Srv) Handle(w Writer) {\n  data := `}\nfunc Hidden() {\n`\n}\nfunc Ready() bool { return true }",
            "1\tstruct\tSrv\t0\n2\tfunc\tHandle\t0\n7\tfunc\tReady\t0\n",
        ),
        (
            "java",
            "public final class Repo<T> {\n  public static @SuppressWarnings(\"unchecked\") <U extends Comparable<U>> List<U> sort(List<U> xs) {\n    return xs;\n  }\n  protected synchronized T load() { return null; }\n}",
            "1\tclass\tRepo\t0\n2\tmethod\tsort\t1\n5\tmethod\tload\t1\n",
        ),
        (
            "cs",
            "public partial class Repo<T> {\n  public new virtual Task<List<T>> Fetch<U>()\n    where U : class, new()\n  {\n    return default;\n  }\n  public readonly ref struct Cursor {}\n  public (int Count, T Value) Read() => default;\n}",
            "1\tclass\tRepo\t0\n2\tmethod\tFetch\t1\n7\tstruct\tCursor\t1\n8\tmethod\tRead\t1\n",
        ),
        (
            "cs",
            "class Repo {\n  static readonly Repo Default =\n    new Repo();\n  private Repo() {}\n  public Task<(int Count, string Value)> LoadAsync() => default;\n}",
            "1\tclass\tRepo\t0\n4\tconstructor\tRepo\t1\n5\tmethod\tLoadAsync\t1\n",
        ),
        (
            "kt",
            "data class Item(val id: Int)\nclass Repo {\n  private suspend fun <T> List<T>.fetch(): String = \"\"\"\n    fun hidden() {\n  \"\"\"\n  suspend fun load() {}\n}",
            "1\tclass\tItem\t0\n2\tclass\tRepo\t0\n3\tfun\tfetch\t1\n6\tfun\tload\t1\n",
        ),
        (
            "swift",
            "public actor Store {\n  let raw = \"\"\"\n  extension Fake {\n  \"\"\"\n}\nextension Store {\n  nonisolated func read() {}\n}",
            "1\tactor\tStore\t0\n6\textension\tStore\t0\n7\tfunc\tread\t1\n",
        ),
        (
            "bash",
            "outer() {\n  bits=$((\n    1 << 4\n  ))\n  cat <<-EOF <<'END'\n\tfake() {\n\tEOF\nfunction hidden {\nEND\n  inner() { :; }\n}\nafter() { :; }",
            "1\tfunction\touter\t0\n10\tfunction\tinner\t1\n12\tfunction\tafter\t0\n",
        ),
    ] {
        let count = rows.lines().count();
        let expected = format!(
            "line\tkind\tname\tlevel\n{rows}[symbol_outline symbols={count} truncated=false]"
        );
        for ext in extensions.split_whitespace() {
            let name = format!("例 子.{ext}");
            for newline in ["\r\n", "\n"] {
                fs::write(
                    root.join(&name),
                    format!("\u{feff}{}", source.replace('\n', newline)),
                )?;
                let result = tools.symbol_outline(&ctx, Path::new(&name), count as u64)?;
                assert_eq!(read_only(result)?, expected, "{ext}");
            }
        }
    }
    Ok(())
}

#[test]
fn outline_masks_multiline_literals_comments_and_sensitive_titles() -> TestResult {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("workspace");
    fs::create_dir(&root)?;
    let mut tools = tools(&root, &temp.path().join("history"))?;
    let ctx = context(AgentMode::SandboxAuto, false, None, 100);
    for (name, text) in [
        (
            "text.rs",
            "/* nested /* } */\nfn fake() {}\n*/\nlet s = r##\"first \"#\nfn fake() {}\n\"##;\nlet t = \"\nfn fake() {}\n\";\nfn real() {}",
        ),
        (
            "text.py",
            "\"\"\"module\ndef fake(): pass\n\"\"\"\ndef real(): pass",
        ),
        (
            "text.ts",
            "const text = \u{60}escaped \\\u{60}\nexport function fake() {}\n\u{60};\nexport function real() {}",
        ),
        (
            "text.md",
            "\u{60}\u{60}\u{60}\n# fake\n\u{60}\u{60}\u{60}\n# real",
        ),
        (
            "text.go",
            "// func fake() {\n/*\ntype Fake struct {}\n*/\nvar real = `raw\nfunc fake() { }\n}\\`",
        ),
        (
            "text.java",
            "// interface Fake {\n/* class Fake { */\nString block = \"\"\"\npublic void fake() { }\n}\n\"\"\";\nclass real {}",
        ),
        (
            "text.kt",
            "/* nested /* } */\nobject Fake {}\n*/\nval text = \"\"\"\nfun fake() { }\n}\n\"\"\"\nfun real() {}",
        ),
        (
            "text.cs",
            "// class Fake {\n/*\nvoid Fake() {}\n*/\nvar s = @\"a \"\"quote\"\"\npublic int Fake { get; }\n}\";\nvar raw = \"\"\"\"\n\"\"\"\nrecord Fake();\n\"\"\"\";\nclass real {}",
        ),
        (
            "text.swift",
            "/* nested /* { */\nclass Fake {}\n*/\nlet raw = #\"\"\"\n\"\"\"\nactor Fake { }\n}\n\"\"\"#\nfunc real() {}",
        ),
        (
            "text.sh",
            "# fake() {\necho 'quoted\nfunction fake {\n}'\necho \"a <<EOF\nfake() {\"\ncat <<'FIRST' <<-\"NEXT\"\nfake() {\nFIRST\n\tfunction fake { }\n\tNEXT\ncat <<\\END\nfake() { :; }\nEND\ncat <<< 'not heredoc'\nreal() { :; }",
        ),
        (
            "quotes.bash",
            "printf $'can\\'t'\ncat <<\"E\\OF\"\nfake() {\nE\\OF\nreal() { :; }",
        ),
        (
            "quotes.cs",
            "var a = @$\"a \"\"quoted\"\" line\nclass Fake {\n\";\nvar b = $$\"\"\"\npublic void Fake() {\n\"\"\";\nclass real {}",
        ),
        (
            "quotes.java",
            "String s = \"\"\"\n\\\"\"\"\nclass Fake {\n\"\"\";\n/*\ninterface Hidden {\n*/\nclass real {}",
        ),
    ] {
        fs::write(root.join(name), text)?;
        let output = read_only(tools.symbol_outline(&ctx, Path::new(name), 10)?)?;
        assert!(output.contains("\treal\t0\n"), "{name}");
        assert!(
            output.ends_with("[symbol_outline symbols=1 truncated=false]"),
            "{name}"
        );
    }
    fs::write(
        root.join("heading.md"),
        concat!("# pass", "word handling\n"),
    )?;
    let output = read_only(tools.symbol_outline(&ctx, Path::new("heading.md"), 10)?)?;
    assert!(output.contains("\t[redacted sensitive output]\t0\n"));
    assert!(!output.contains("handling"));
    Ok(())
}

#[test]
fn outline_redacts_full_identifiers_before_clipping_in_all_six_languages() -> TestResult {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("workspace");
    fs::create_dir(&root)?;
    let mut tools = tools(&root, &temp.path().join("history"))?;
    let ctx = context(AgentMode::SandboxAuto, false, None, 100);
    let name = format!("{}{}", "名".repeat(60), concat!("pass", "word"));
    for (file, text) in [
        ("names.go", format!("func {name}() {{}}")),
        ("names.java", format!("class {name} {{}}")),
        ("names.kt", format!("suspend fun {name}() {{}}")),
        ("names.cs", format!("public class {name} {{}}")),
        ("names.swift", format!("actor {name} {{}}")),
        ("names.sh", format!("{name}() {{ :; }}")),
    ] {
        fs::write(root.join(file), text)?;
        let output = read_only(tools.symbol_outline(&ctx, Path::new(file), 1)?)?;
        assert!(
            output.ends_with(
                "\t[redacted sensitive output]\t0\n[symbol_outline symbols=1 truncated=false]"
            ),
            "{file}"
        );
        assert!(!output.contains('名'));
    }
    Ok(())
}

#[test]
fn outline_stops_at_symbol_line_name_and_stream_budgets() -> TestResult {
    use std::io::Write;
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("workspace");
    fs::create_dir(&root)?;
    let mut tools = tools(&root, &temp.path().join("history"))?;
    let ctx = context(AgentMode::Ask, false, None, 100);
    let file = Path::new("大纲.md");
    let path = root.join(file);
    fs::write(&path, format!("{}# overflow", "# 项\n".repeat(500)))?;
    let output = read_only(tools.symbol_outline(&ctx, file, 500)?)?;
    assert_eq!(output.matches("\theading\t项\t0\n").count(), 500);
    assert!(output.ends_with("500\theading\t项\t0\n[symbol_outline symbols=500 truncated=true]"));
    for max in [0, 501, u64::MAX] {
        assert!(matches!(
            tools.symbol_outline(&ctx, file, max),
            Err(NativeToolError::InvalidInput(_))
        ));
    }
    fs::write(&path, format!("# {}\tend\n", "名".repeat(80)))?;
    let output = read_only(tools.symbol_outline(&ctx, file, 1)?)?;
    assert!(output.ends_with(&format!(
        "\t{}\t0\n[symbol_outline symbols=1 truncated=true]",
        "名".repeat(53)
    )));
    fs::write(&path, format!("# first\n# {}\n# tail", "字".repeat(6000)))?;
    let output = read_only(tools.symbol_outline(&ctx, file, 10)?)?;
    assert!(output.ends_with("1\theading\tfirst\t0\n[symbol_outline symbols=1 truncated=true]"));

    // Exactly 4 MiB, then cross the boundary with a second declaration.
    let mut stream = fs::File::create(&path)?;
    let row = format!("{}\n", "x".repeat(4095));
    for _ in 0..1023 {
        stream.write_all(row.as_bytes())?;
    }
    stream.write_all(format!("{}\n# end\n", "x".repeat(4089)).as_bytes())?;
    assert_eq!(stream.metadata()?.len(), 4 * 1024 * 1024);
    drop(stream);
    for truncated in [false, true] {
        if truncated {
            fs::OpenOptions::new()
                .append(true)
                .open(&path)?
                .write_all(b"# unseen\n")?;
        }
        let output = read_only(tools.symbol_outline(&ctx, file, 10)?)?;
        assert!(output.ends_with(&format!(
            "1025\theading\tend\t0\n[symbol_outline symbols=1 truncated={truncated}]"
        )));
    }
    for invalid in [b"# a\0b".as_slice(), b"# \xff"] {
        fs::write(&path, invalid)?;
        assert!(matches!(
            tools.symbol_outline(&ctx, file, 10),
            Err(NativeToolError::InvalidInput(_))
        ));
    }
    Ok(())
}

#[test]
fn inspections_refuse_injection_escapes_and_inactive_contexts() -> TestResult {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("repo");
    fs::create_dir(&root)?;
    let outside = temp.path().join("outside.rs");
    fs::write(&outside, "fn outside() {}")?;
    fs::hard_link(&outside, root.join("alias.rs"))?;
    let mut tools = tools(&root, &temp.path().join("history"))?;
    let mut ctx = context(AgentMode::SandboxAuto, false, None, 100);
    for path in [
        "",
        "../outside.rs",
        "a/../b.rs",
        ".GiT/config.rs",
        "a:stream.rs",
        "a\nb.rs",
    ] {
        let path = Path::new(path);
        assert!(matches!(
            tools.symbol_outline(&ctx, path, 200),
            Err(NativeToolError::InvalidInput(_))
        ));
        assert!(matches!(
            tools.git_diff_stat(&ctx, Some(path), false, None),
            Err(NativeToolError::InvalidInput(_))
        ));
    }
    #[cfg(windows)]
    for alias in ["item.rs ", "item.rs.", ".git /config", "a/.. /b.rs"] {
        let path = Path::new(alias);
        assert!(matches!(
            tools.symbol_outline(&ctx, path, 1),
            Err(NativeToolError::InvalidInput(_))
        ));
        assert!(matches!(
            tools.git_diff_stat(&ctx, Some(path), false, None),
            Err(NativeToolError::InvalidInput(_))
        ));
    }
    for path in [outside.as_path(), Path::new("alias.rs")] {
        assert!(tools.symbol_outline(&ctx, path, 200).is_err());
        assert!(tools.git_diff_stat(&ctx, Some(path), false, None).is_err());
    }
    for path in [
        "--upload-pack",
        "-e",
        "--",
        ":(exclude)abc",
        "a*",
        "a?",
        "[a]",
    ] {
        assert!(matches!(
            tools.git_diff_stat(&ctx, Some(Path::new(path)), false, None),
            Err(NativeToolError::InvalidInput(_))
        ));
    }
    for base in [
        "",
        "--upload-pack",
        "-e",
        "--output=file",
        "HEAD:path",
        "HEAD~1",
        "HEAD^",
        "HEAD@{0}",
        "a..b",
        "ref bad",
        "a//b",
        "a/-e",
        "a.lock",
        "a/",
        ".hidden",
        "a\nb",
        "a\\b",
        "a;b",
        "HEAD\0",
        &"a".repeat(257),
    ] {
        assert!(matches!(
            tools.git_diff_stat(&ctx, None, true, Some(base)),
            Err(NativeToolError::InvalidInput(_))
        ));
    }
    ctx.deadline = Instant::now();
    assert!(matches!(
        tools.git_diff_stat(&ctx, None, false, None),
        Err(NativeToolError::TimedOut)
    ));
    assert!(matches!(
        tools.symbol_outline(&ctx, Path::new("a.rs"), 1),
        Err(NativeToolError::TimedOut)
    ));
    ctx.cancellation.cancel();
    assert!(matches!(
        tools.git_diff_stat(&ctx, None, false, None),
        Err(NativeToolError::Cancelled)
    ));
    assert!(matches!(
        tools.symbol_outline(&ctx, Path::new("a.rs"), 1),
        Err(NativeToolError::Cancelled)
    ));
    Ok(())
}

fn fixture_git(root: &Path, args: &[&str]) -> TestResult {
    let result = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.autocrlf=false",
            "-c",
            "user.name=Fixture",
            "-c",
            concat!("user.email=fixture", "@local.invalid"),
        ])
        .args(args)
        .output()?;
    if !result.status.success() {
        return Err("local Git fixture failed".into());
    }
    Ok(())
}

#[test]
fn git_stat_separates_index_worktree_base_and_deleted_paths() -> TestResult {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("工作 区");
    fs::create_dir_all(root.join("源"))?;
    let git = |args: &[&str]| fixture_git(&root, args);
    git(&["init", "-q", "-b", "main"])?;
    let file = Path::new("源/例 子.rs");
    fs::write(root.join(file), "line1\r\n")?;
    fs::write(root.join("removed"), "old\n")?;
    git(&["add", "--", "."])?;
    git(&["commit", "--no-gpg-sign", "-qm", "base"])?;
    git(&["branch", "topic/起点"])?;
    fs::write(root.join(file), "line1\r\nline2\r\n")?;
    git(&["add", "--", "源"])?;
    fs::write(root.join(file), "line1\r\nline2\r\nline3\r\nline4\r\n")?;
    fs::remove_file(root.join("removed"))?;
    let mut tools = tools(&root, &temp.path().join("history"))?;
    for (staged, base, path, additions) in [
        (false, None, file, 2),
        (true, None, file, 1),
        (true, Some("HEAD"), file, 1),
        (false, Some("topic/起点"), Path::new("源"), 3),
    ] {
        let ctx = context(AgentMode::Ask, false, None, 100);
        let out = read_only(tools.git_diff_stat(&ctx, Some(path), staged, base)?)?;
        assert!(
            out.starts_with(&format!("--numstat\n{additions}\t0\t源/例 子.rs\n--stat\n")),
            "{out}"
        );
        assert!(out.contains("例 子.rs |"));
        assert!(out.ends_with(&format!("[git_diff_stat staged={staged} truncated=false]")));
        assert!(!out.contains("removed") && !out.contains("line2"));
    }
    let ctx = context(AgentMode::SandboxAuto, false, None, 100);
    let deleted = read_only(tools.git_diff_stat(&ctx, Some(Path::new("removed")), false, None)?)?;
    assert!(deleted.starts_with("--numstat\n0\t1\tremoved\n--stat\n"));
    assert!(
        tools
            .git_diff_stat(&ctx, None, false, Some("absent"))
            .is_err()
    );
    Ok(())
}

#[test]
fn git_stat_caps_sections_by_rows_and_utf8_bytes() -> TestResult {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("repo");
    fs::create_dir(&root)?;
    fixture_git(&root, &["init", "-q", "-b", "main"])?;
    let mut tools = tools(&root, &temp.path().join("history"))?;
    for dir in ["short", "long"] {
        fs::create_dir(root.join(dir))?;
        let suffix = if dir == "long" {
            "界".repeat(60)
        } else {
            String::new()
        };
        for n in 0..110 {
            fs::write(root.join(format!("{dir}/{n:03}{suffix}")), "row\n")?;
        }
        fixture_git(&root, &["add", "--", dir])?;
        let ctx = context(AgentMode::Ask, false, None, 100);
        let out = read_only(tools.git_diff_stat(&ctx, Some(Path::new(dir)), true, None)?)?;
        let (numeric, stat) = out
            .strip_prefix("--numstat\n")
            .and_then(|s| s.strip_suffix("[git_diff_stat staged=true truncated=true]"))
            .and_then(|s| s.split_once("--stat\n"))
            .ok_or("missing truncated stat sections")?;
        for section in [numeric, stat] {
            assert!(section.ends_with('\n'));
            assert!(section.len() <= 16 * 1024);
            assert!((1..=100).contains(&section.lines().count()));
            assert!(!section.contains('\u{fffd}'));
        }
        let row_bytes = format!("1\t0\t{dir}/000{suffix}\n").len();
        assert_eq!(numeric.lines().count(), 100.min(16384 / row_bytes));
        assert!(stat.contains(" | ") && stat.contains("..."));
    }
    Ok(())
}

#[test]
fn git_stat_rejects_foreign_metadata_and_unsafe_config() -> TestResult {
    let temp = tempfile::tempdir()?;
    let repo = temp.path().join("repo");
    let root = temp.path().join("workspace");
    fs::create_dir(&repo)?;
    fs::create_dir(&root)?;
    fixture_git(&repo, &["init", "-q", "-b", "main"])?;
    fs::write(repo.join("tracked"), "fixture\n")?;
    fixture_git(&repo, &["add", "--", "tracked"])?;
    fs::write(root.join(".git"), "gitdir: ../repo/.git\n")?;
    let mut tools = tools(&root, &temp.path().join("history"))?;
    let ctx = context(AgentMode::Ask, false, None, 100);
    assert!(matches!(
        tools.git_diff_stat(&ctx, None, false, None),
        Err(NativeToolError::TargetChanged)
    ));
    fixture_git(&repo, &["commit", "--no-gpg-sign", "-qm", "base"])?;
    fixture_git(
        &repo,
        &["worktree", "add", "-q", "--detach", "../linked", "HEAD"],
    )?;
    fs::copy(temp.path().join("linked/.git"), root.join(".git"))?;
    assert!(matches!(
        tools.git_diff_stat(&ctx, None, true, Some("HEAD")),
        Err(NativeToolError::TargetChanged)
    ));
    fs::remove_file(root.join(".git"))?;
    fixture_git(&root, &["init", "-q", "-b", "main"])?;
    for (key, value) in [
        ("filter.fixture.clean", "invalid-fixture-command"),
        ("include.path", "other-config"),
        ("diff.orderFile", "untrusted"),
        ("core.attributesFile", "untrusted"),
        ("core.excludesFile", "untrusted"),
        ("core.worktree", "."),
    ] {
        fixture_git(&root, &["config", "--local", key, value])?;
        assert!(
            matches!(
                tools.git_diff_stat(&ctx, None, false, None),
                Err(NativeToolError::InvalidInput(_))
            ),
            "{key}"
        );
        fixture_git(&root, &["config", "--local", "--unset", key])?;
    }
    Ok(())
}

#[test]
fn discovery_never_follows_links_even_when_negated_or_explicit() -> TestResult {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("工作区");
    let outside = temp.path().join("outside");
    fs::create_dir_all(root.join("src/sub"))?;
    fs::create_dir_all(root.join("sibling"))?;
    fs::create_dir_all(root.join("blocked"))?;
    fs::create_dir(&outside)?;
    fs::write(
        root.join(".gitignore"),
        "\u{feff}*.rs\r\nblocked/\r\n!blocked/visible.rs\r\n",
    )?;
    fs::write(
        root.join("src/.gitignore"),
        "!keep.rs\r\n!escape/\r\n!loop/\r\n!alias.rs\r\n",
    )?;
    fs::write(root.join("src/sub/.gitignore"), "keep.rs\n!visible.rs\n")?;
    for path in [
        "src/keep.rs",
        "src/sub/visible.rs",
        "src/sub/keep.rs",
        "sibling/keep.rs",
        "blocked/visible.rs",
    ] {
        fs::write(root.join(path), "fn marker() {}\r\n")?;
    }
    fs::write(outside.join("other.rs"), "fn marker_outside() {}")?;
    fs::write(outside.join("rules"), "!keep.rs")?;
    #[cfg(unix)]
    use std::os::unix::fs::symlink as link_file;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_file as link_file;
    link_file(outside.join("other.rs"), root.join("src/alias.rs"))?;
    link_file(outside.join("rules"), root.join("sibling/.gitignore"))?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, root.join("src/escape"))?;
        std::os::unix::fs::symlink(&root, root.join("src/loop"))?;
    }
    #[cfg(windows)]
    {
        for (link, target) in [("escape", r"..\..\outside"), ("loop", "..")] {
            let result = Command::new("cmd.exe")
                .current_dir(root.join("src"))
                .args(["/D", "/C", "mklink", "/J", link, target])
                .output()?;
            assert!(result.status.success(), "junction creation failed");
            assert!(fs::canonicalize(root.join("src").join(link))?.is_dir());
        }
    }
    let mut tools = tools(&root, &temp.path().join("history"))?;
    let ctx = context(AgentMode::Ask, false, None, 100);
    assert_eq!(
        read_only(tools.glob(&ctx, "**/*.rs")?)?,
        "src/keep.rs\nsrc/sub/visible.rs"
    );
    for out in [
        read_only(tools.list_dir(&ctx, Path::new("."), 4)?)?,
        read_only(tools.search(&ctx, Path::new("."), "fn marker")?)?.replace('\\', "/"),
        read_only(tools.search(&ctx, Path::new("src"), "fn marker")?)?.replace('\\', "/"),
    ] {
        assert!(out.contains("src/keep.rs") && out.contains("src/sub/visible.rs"));
        for hidden in [
            "escape",
            "loop",
            "alias.rs",
            "other.rs",
            "sub/keep.rs",
            "sibling/keep.rs",
            "blocked",
            "outside",
        ] {
            assert!(!out.contains(hidden), "{hidden}");
        }
    }
    for target in [
        "src/escape",
        "src/loop",
        "src/alias.rs",
        "src/escape/other.rs",
        "src/loop/src/keep.rs",
    ] {
        let path = Path::new(target);
        assert!(matches!(
            tools.list_dir(&ctx, path, 1),
            Err(NativeToolError::TargetChanged)
        ));
        assert!(matches!(
            tools.search(&ctx, path, "marker"),
            Err(NativeToolError::TargetChanged)
        ));
        assert!(matches!(
            tools.symbol_outline(&ctx, path, 10),
            Err(NativeToolError::TargetChanged)
        ));
        assert!(matches!(
            tools.git_diff_stat(&ctx, Some(path), false, None),
            Err(NativeToolError::TargetChanged)
        ));
    }
    assert!(read_only(tools.search(&ctx, Path::new("blocked/visible.rs"), "marker")?)?.is_empty());
    Ok(())
}
