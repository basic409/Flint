use super::{Result, run_dart};
use flint_protocol::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json, to_value};
use std::{fs, path::Path};

#[path = "../../tests/fixtures/mod.rs"]
mod fixtures;

#[derive(Default)]
struct Cases {
    requests: Vec<(&'static str, Value)>,
    expected: Vec<Value>,
}

impl Cases {
    fn valid<T: DeserializeOwned + Serialize>(&mut self, input: Value) -> Result<()> {
        let typed = T::deserialize(&input)?;
        let canonical = to_value(typed)?;
        let name = model_name::<T>();
        // Send both the actual Rust serialization and any legacy input that
        // Serde normalized (e.g. absent Option fields become explicit nulls).
        if input != canonical {
            self.requests.push((name, input));
            self.expected.push(canonical.clone());
        }
        self.requests.push((name, canonical.clone()));
        self.expected.push(canonical);
        Ok(())
    }

    fn invalid<T: DeserializeOwned>(&mut self, input: Value) {
        assert!(
            T::deserialize(&input).is_err(),
            "Rust accepted invalid {}",
            model_name::<T>()
        );
        self.requests.push((model_name::<T>(), input));
        self.expected.push(Value::Null);
    }
}

fn model_name<T>() -> &'static str {
    std::any::type_name::<T>()
        .rsplit("::")
        .next()
        .expect("Rust type name")
}

fn dart_round_trip(input: &[u8]) -> Result<Vec<u8>> {
    const SCRIPT: &str = "tool/protocol_round_trip.dart";
    let desktop = Path::new(super::DESKTOP);
    if desktop.join(".dart_tool/package_config.json").is_file() {
        return run_dart(&[SCRIPT], input);
    }
    // A clean backend worktree has no Flutter build. Resolve the same package
    // import against its actual lib/ without running pub or writing to the app.
    let config = serde_json::to_vec(&json!({"configVersion":2,"packages":[{
        "name":"flint","rootUri":"../../apps/desktop/","packageUri":"lib/"
    }]}))?;
    let dir = format!("../../TMP/protocol-roundtrip-{}", std::process::id());
    let root = desktop.join(&dir);
    fs::create_dir_all(desktop.join("../../TMP"))?;
    fs::create_dir(&root)?;
    let file = root.join("package_config.json");
    let args = format!("--packages={dir}/package_config.json");
    let output = (|| {
        fs::write(&file, config)?;
        run_dart(&[&args, SCRIPT], input)
    })();
    if file.try_exists()? {
        fs::remove_file(file)?;
    }
    fs::remove_dir(root)?;
    output
}

#[test]
fn serde_and_dart_agree_on_wire_samples() -> Result<()> {
    let mut cases = Cases::default();
    let mut events = Vec::new();
    for envelope in fixtures::envelopes() {
        cases.valid::<EventDelta>(envelope.clone())?;
        events.push(envelope);
    }
    cases.valid::<EventPage>(json!({"head":u64::MAX.to_string(), "events":events}))?;
    let goal = json!({"objective":"发布","criteria":[{"id":"a","text":"验收","done":true}],"status":"completed"});
    for command in [
        json!({"type":"ListWorkspaceFiles","workspace_id":1,"query":"src","limit":12}),
        json!({"type":"ListWorkspaceFiles","workspace_id":1,"limit":10}),
        json!({"type":"ListSkills","workspace_id":1}),
        json!({"type":"ListSkills"}),
        json!({"type":"GetSessionGoal","chat_id":"chat-1"}),
        json!({"type":"SetSessionGoal","chat_id":"chat-1","goal":goal}),
        json!({"type":"SetSessionGoal","chat_id":"chat-1","goal":null}),
        json!({"type":"ToggleGoalCriterion","chat_id":"chat-1","criterion_id":"a","done":true}),
    ] {
        cases.valid::<DesktopCommand>(command)?;
    }
    cases.invalid::<DesktopCommand>(json!({"type":"ListSkills","workspace_id":1,"path":"."}));
    cases.invalid::<DesktopCommand>(json!({"type":"SetSessionGoal","chat_id":"chat-1","goal":{"objective":"x","status":"unknown"}}));
    cases.valid::<DesktopReply>(json!({"type":"WorkspaceFiles","entries":[{"relative_path":"src","is_dir":true,"score":6}]}))?;
    for source in ["workspace", "user"] {
        cases.valid::<DesktopReply>(json!({"type":"Skills","skills":[{"name":"review","description":"审查","source":source,"relative_path":"review/SKILL.md","enabled":true}]}))?;
    }
    for value in [
        goal,
        json!({"objective":"测试","criteria":[{"id":"b","text":"检查"}]}),
        json!(null),
    ] {
        cases
            .valid::<DesktopReply>(json!({"type":"SessionGoal","chat_id":"chat-1","goal":value}))?;
    }
    cases.valid::<DesktopCommand>(json!({"type":"ServerInfo"}))?;
    for workspace_id in [Some(7), None] {
        cases.valid::<DesktopCommand>(json!({"type":"ListPlugins","workspace_id":workspace_id}))?;
    }
    cases.valid::<DesktopCommand>(json!({"type":"ListPlugins"}))?;
    for invalid in [
        json!({"type":"ListPlugins","workspace_id":-1}),
        json!({"type":"ListPlugins","path":"."}),
        json!({"type":"SetPluginEnabled","dir_name":"style"}),
        json!({"type":"SetPluginEnabled","enabled":true}),
        json!({"type":"SetPluginEnabled","dir_name":"style","enabled":"false"}),
        json!({"type":"SetPluginEnabled","dir_name":"style","enabled":true,"workspace_id":7}),
    ] {
        cases.invalid::<DesktopCommand>(invalid);
    }
    for dir in ["", "../style", r"a\b", ".", "a\n", "插件", &"a".repeat(65)] {
        cases.invalid::<DesktopCommand>(
            json!({"type":"SetPluginEnabled","dir_name":dir,"enabled":null}),
        );
    }
    cases.valid::<DesktopCommand>(
        json!({"type":"SetPluginEnabled","dir_name":"A_9-".repeat(16),"enabled":false}),
    )?;
    for enabled in [Some(true), Some(false), None] {
        cases.valid::<DesktopCommand>(
            json!({"type":"SetPluginEnabled","dir_name":"style","enabled":enabled}),
        )?;
    }
    cases.valid::<DesktopReply>(json!({
        "type":"Plugins",
        "plugins":[{"dir_name":"style","name":"格式","scope":"Workspace","shadows_global":true,
            "enabled":false,"enabled_override":false,"hooks":1,"skills":2,"rules":3,"mcp":0}],
        "diagnostics":[{"path":"plugins/broken/plugin.json","reason":"missing plugin.json"}]
    }))?;
    let mut note = json!({"title":"构建","content":"本地验证","pinned":true,"enabled":false});
    let mut save_note = json!({"type":"UpsertWorkspaceMemory","workspace_id":7,"memory":note});
    cases.valid::<DesktopCommand>(save_note.clone())?;
    save_note["id"] = json!(3);
    cases.valid::<DesktopCommand>(save_note.clone())?;
    save_note["memory"]["category"] = json!("workflow");
    cases.invalid::<DesktopCommand>(save_note);
    note["id"] = json!(3);
    note["updated_at"] = json!("123");
    cases.valid::<DesktopReply>(
        json!({"type":"WorkspaceMemories","workspace_id":7,"memories":[note]}),
    )?;
    cases.valid::<DesktopReply>(
        json!({"type":"WorkspaceMemorySaved","workspace_id":7,"memory":note}),
    )?;
    cases.valid::<DesktopCommand>(json!({"type":"GetPriceCatalog"}))?;
    cases.valid::<DesktopReply>(json!({"type":"PriceCatalog","entries":[{
        "provider":"openai","model_id":"gpt-4o","input_price":"2.5","output_price":"10",
        "cache_read_price":"1.25","cache_write_price":null,"catalog_version":"text-usd-2027-01"
    }]}))?;
    for command in ["DetectStopHookPresets", "GetStopHook", "ClearStopHook"] {
        cases.valid::<DesktopCommand>(json!({"type":command,"workspace_id":7}))?;
        cases.invalid::<DesktopCommand>(json!({"type":command,"workspace_id":7,"path":"."}));
    }
    let preset = json!({
        "id":"rust-test@apps/core","stack":"rust","label_zh":"Rust 测试","label_en":"Rust tests",
        "description_zh":"运行 Rust 测试","description_en":"Run Rust tests",
        "program":"cargo","args":["test"],"timeout_secs":300,"relative_workdir":"apps/core"
    });
    cases.valid::<DesktopReply>(json!({"type":"StopHookPresets","presets":[preset]}))?;
    cases.valid::<DesktopReply>(json!({"type":"StopHookPresets","presets":[]}))?;
    cases.valid::<DesktopReply>(
        json!({"type":"StopHook","preset":preset,"verifier_registered":true}),
    )?;
    cases.valid::<DesktopReply>(
        json!({"type":"StopHook","preset":null,"verifier_registered":false}),
    )?;
    let mut save = json!({"type":"SaveStopHook","workspace_id":7,
        "preset_id":"rust-test@apps/core","timeout_secs":300});
    cases.valid::<DesktopCommand>(save.clone())?;
    save["program"] = json!("other");
    cases.invalid::<DesktopCommand>(save);
    cases.valid::<DesktopCommand>(json!({"type":"CheckUpdate"}))?;
    cases.valid::<DesktopCommand>(json!({"type":"UpdateStatus"}))?;
    cases.valid::<DesktopCommand>(json!({"type":"DownloadUpdate","version":"0.1.1-alpha"}))?;
    cases.valid::<DesktopCommand>(
        json!({"type":"ApplyUpdate","version":"0.1.1-alpha","desktop_pid":42}),
    )?;
    cases.invalid::<DesktopCommand>(
        json!({"type":"DownloadUpdate","version":"1.0.0","url":"https://example.invalid"}),
    );
    cases.invalid::<DesktopCommand>(
        json!({"type":"ApplyUpdate","version":"1.0.0","desktop_pid":1,"force":true}),
    );
    for phase in [
        "Checking",
        "Current",
        "Available",
        "Downloading",
        "Verifying",
        "Ready",
        "Failed",
    ] {
        cases.valid::<DesktopReply>(json!({"type":"UpdateState","phase":phase,"current_version":"0.1.0-alpha","version":"0.1.1-alpha","notes":"修复问题","downloaded":10,"total":20}))?;
    }
    cases.valid::<DesktopCommand>(
        json!({"type":"GitSwitchBranch","workspace_id":1,"branch":"topic","create":true}),
    )?;
    cases.valid::<DesktopCommand>(
        json!({"type":"WorktreeCommit","session_id":"chat-1","turn_id":"t","message":"修复"}),
    )?;
    cases.valid::<DesktopCommand>(
        json!({"type":"CreateWorktreeSession","workspace_id":1,"base_branch":"main"}),
    )?;
    cases.valid::<DesktopCommand>(
        json!({"type":"MergeWorktreeBack","workspace_id":1,"session_id":"chat-1","turn_id":"t","target_branch":"main","target_head":"a","source_head":"b","strategy":"Squash"}),
    )?;
    cases.valid::<DesktopCommand>(
        json!({"type":"WorktreeFileDiff","workspace_id":1,"session_id":"chat-1","turn_id":"t","target_branch":"main","target_head":"a","source_head":"b","path":"file"}),
    )?;
    cases.valid::<DesktopCommand>(
        json!({"type":"WorktreeMerge","session_id":"chat-1","turn_id":"t","target_branch":"main"}),
    )?;
    cases.valid::<DesktopCommand>(
        json!({"type":"WorktreeDiscard","session_id":"chat-1","turn_id":"t","confirm":false}),
    )?;
    cases.invalid::<DesktopCommand>(
        json!({"type":"WorktreeDiscard","session_id":"chat-1","turn_id":"t"}),
    );
    cases.valid::<DesktopCommand>(json!({"type":"GitPush","workspace_id":1,"remote":"origin","source_branch":"main","target_branch":"topic"}))?;
    cases.invalid::<DesktopCommand>(json!({"type":"GitPush","workspace_id":1,"remote":"origin","source_branch":"main","target_branch":"topic","force":true}));
    cases
        .valid::<DesktopCommand>(json!({"type":"ResolveGit","request_id":"r","approved":false}))?;
    cases.valid::<DesktopReply>(json!({"type":"GitApproval","operation":"git_push","request_id":"r","target":"https://example.invalid/org/repo","arguments":["origin","main","topic"],"risk":"外部可见","impact":"发布提交","expires_at_ms":u64::MAX.to_string(),"commits":[{"hash":"tip","subject":"调整"}]}))?;
    cases.valid::<DesktopReply>(json!({"type":"GitResult","operation":"git_push","head":"tip","compare_url":"https://example.invalid/org/repo/compare/topic"}))?;
    for command in ["GitBranches", "GitRemotes"] {
        cases.valid::<DesktopCommand>(json!({"type":command,"workspace_id":1}))?;
        cases.invalid::<DesktopCommand>(json!({"type":command,"workspace_id":1,"path":"."}));
    }
    cases.valid::<DesktopCommand>(
        json!({"type":"WorktreeSummary","session_id":"chat-1","turn_id":"turn"}),
    )?;
    cases.valid::<DesktopReply>(json!({"type":"GitBranches","branches":[{"name":"main","remote":false,"current":true,"upstream":"origin/main","ahead":1,"behind":0}]}))?;
    cases.valid::<DesktopReply>(json!({"type":"GitRemotes","remotes":[{"name":"origin","url":"https://example.invalid/a/b"}]}))?;
    cases.valid::<DesktopReply>(json!({"type":"WorktreeSummary","session_id":"chat-1","turn_id":"turn","branch":"flint/task","base_commit":"base","head":"tip","commits":[{"hash":"tip","subject":"修改"}],"files_changed":1,"insertions":4,"deletions":1,"untracked":0,"dirty":false,"can_fast_forward":true}))?;
    cases.valid::<DesktopCommand>(json!({"type":"UploadImage","session_id":"chat-1","turn_id":"t1","image_id":"a","mime_type":"image/png","offset":0,"total_bytes":67,"data_base64":"iVBORw=="}))?;
    cases.valid::<DesktopCommand>(
        json!({"type":"DropImage","session_id":"chat-1","turn_id":"t1","image_id":"a"}),
    )?;
    cases.valid::<DesktopCommand>(json!({"type":"SendWithImages","session_id":"chat-1","turn_id":"t1","role":"Executor","prompt":"检查","image_ids":["a"]}))?;
    cases.invalid::<DesktopCommand>(json!({"type":"SendWithImages","session_id":"chat-1","turn_id":"t1","role":"Executor","prompt":"检查","image_ids":["a"],"path":"file"}));
    cases.valid::<DesktopReply>(json!({"type":"ImageProgress","next_offset":4}))?;
    cases.valid::<DesktopCommand>(
        json!({"type":"SearchHistory","query":"检索","workspace_id":7,"limit":20}),
    )?;
    cases.valid::<DesktopCommand>(json!({
        "type":"SearchSessions","query":"代码","workspace_id":7,
        "tag":"项目","pinned_only":true,"limit":20
    }))?;
    cases.valid::<DesktopCommand>(json!({
        "type":"SetSessionTags","session_id":"chat-1","tags":["项目","中文"]
    }))?;
    cases.valid::<DesktopCommand>(json!({"type":"ListSessionTags","workspace_id":7}))?;
    cases.valid::<DesktopCommand>(json!({"type":"SearchHistory","query":"检索","limit":20}))?;
    cases.invalid::<DesktopCommand>(json!({"type":"SearchHistory","query":"a","limit":-1}));
    cases.valid::<DesktopReply>(json!({"type":"SearchResults","results":[{"session_id":"chat-1","turn_no":1,"title":"测试","snippet":"全文\u{2}检索\u{3}"}]}))?;
    cases.valid::<DesktopReply>(json!({"type":"SessionSearchResults","results":[{
        "session_id":"chat-1","title":"测试","snippet":"全文\u{2}检索\u{3}",
        "turn_no":1,"match_offset":3,"updated_at":"42","workspace_id":7,
        "tags":["项目"],"pinned":true,"archived":false
    }]}))?;
    cases.valid::<DesktopReply>(json!({"type":"SearchIndexing"}))?;
    cases.valid::<DesktopReply>(json!({"type":"SessionTags","tags":["项目","中文"]}))?;
    for format in ["OpenAiCompatible", "Anthropic", "OpenAiResponses", "Gemini"] {
        cases.valid::<DesktopCommand>(json!({"type":"SaveProvider","provider":{
            "format":format,"id":"p","name":"回环","base_url":"https://example.invalid","enabled":true
        }}))?;
    }
    cases.valid::<DesktopReply>(json!({"type":"Models","models":[{"model_id":"m","display_name":"示例","input_token_limit":1048576}]}))?;
    for command in [
        json!({"type":"Sessions","before":7}),
        json!({"type":"Sessions","archived":true}),
        json!({"type":"RenameSession","session_id":"chat-1","title":"标题"}),
        json!({"type":"ArchiveSession","session_id":"chat-1","archived":true}),
        json!({"type":"PinSession","session_id":"chat-1","pinned":true}),
        json!({"type":"RenameWorkspace","workspace_id":7,"alias":"桌面工程"}),
        json!({"type":"RenameWorkspace","workspace_id":7,"alias":null}),
        json!({"type":"RemoveWorkspace","workspace_id":7}),
        json!({"type":"DeleteSession","session_id":"chat-1"}),
        json!({"type":"ExportSession","session_id":"chat-1","format":"Json"}),
        json!({"type":"ContinueExport","session_id":"chat-1","format":"Markdown","after":1,"through":2}),
    ] {
        cases.valid::<DesktopCommand>(command)?;
    }
    cases.invalid::<DesktopCommand>(
        json!({"type":"ExportSession","session_id":"chat-1","format":"Raw"}),
    );
    cases.valid::<DesktopReply>(
        json!({"type":"Exported","content":"正文","through":2,"next_after":1}),
    )?;
    cases.valid::<DesktopReply>(json!({"type":"Created","session":{"session_id":"chat-2","label":"新对话","after":"0","pinned":true,"archived":false}}))?;
    cases.valid::<DesktopReply>(
        json!({"type":"ServerInfo","version":"1","executable":"flint-daemon","pid":42}),
    )?;
    cases.valid::<DesktopCommand>(json!({"type":"Shutdown","force":false}))?;
    cases.invalid::<DesktopCommand>(json!({"type":"Shutdown"}));
    cases.valid::<DesktopReply>(json!({"type":"ShutdownBusy","active_tasks":2}))?;
    cases.valid::<DesktopReply>(json!({"type":"TerminalPage","published":"10","text":"","next":"10","dropped":"0","more":true}))?;
    cases.valid::<DesktopCommand>(json!({"type":"ReadUsageTotals","session_id":"chat-1"}))?;
    for field in ["task_id", "before_sequence", "limit"] {
        cases.invalid::<DesktopCommand>(
            json!({"type":"ReadUsageTotals","session_id":"chat-1",(field):"1"}),
        );
    }
    let mut totals = json!({"type":"UsageTotals","session_id":"chat-1","totals":{
        "request_count": "2","input_tokens":u64::MAX.to_string(),"output_tokens":"9007199254740993",
        "original":{"unknown_requests":"2","subtotals":[]},
        "display":{"unknown_requests":"1","subtotals":[{"currency":"USD","confidence":"Reported",
            "amount":"9007199254740993.0000000000000000000000000001","request_count":"1"}]}
    }});
    cases.valid::<DesktopReply>(totals.clone())?;
    totals["totals"]["display"]["subtotals"][0]["amount"] = json!(0.1);
    cases.invalid::<DesktopReply>(totals);
    let request = json!({"type":"ReadUsage","session_id":"chat-1","limit":12});
    cases.valid::<DesktopCommand>(request.clone())?;
    let mut older = request.clone();
    older["before_sequence"] = json!("9007199254740993");
    cases.valid::<DesktopCommand>(older)?;
    for (field, value) in [
        ("task_id", json!("shared")),
        ("before_sequence", json!(42)),
        ("before_sequence", json!("01")),
        ("limit", json!(-1)),
    ] {
        let mut invalid = request.clone();
        invalid[field] = value;
        cases.invalid::<DesktopCommand>(invalid);
    }
    let mut page = json!({"type":"UsagePage","session_id":"chat-1","records":[
        {"sequence":u64::MAX.to_string(),"turn_no":u32::MAX,"prefix_changes":"rules,tools",
         "usage":events.iter().find(|e| e["payload"]["type"]=="UsageUpdated").expect("usage")["payload"]["usage"]},
        {"sequence":"9007199254740993","turn_no":1,"usage":{"request_id":"old","provider":"cli",
         "model":"local","role":"Executor","confidence":"Unknown"}}
    ],"next_before_sequence":"9007199254740993"});
    page["records"][0]["usage"]["cost"]["display_cost"] = json!("9007199254740993.00000001");
    cases.valid::<DesktopReply>(page.clone())?;
    page["records"][1]["sequence"] = json!(1);
    cases.invalid::<DesktopReply>(page);
    let mut cost = events
        .iter_mut()
        .find(|event| event["payload"]["type"] == "UsageUpdated")
        .expect("usage event")["payload"]["usage"]["cost"]
        .take();
    cost.as_object_mut()
        .expect("cost sample")
        .remove("price_effective_from_ms");
    cost.as_object_mut().expect("legacy").remove("input_tier");
    cases.valid::<CostSnapshot>(cost.clone())?;
    cost["input_tier"] =
        json!({"starts_at":u32::MAX,"input_price":"0.00000001","output_price":"10"});
    cases.valid::<CostSnapshot>(cost.clone())?;
    let mut model = json!({"type":"SaveModel","model":{"provider_id":"p","model_id":"m",
        "display_name":"tiered","enabled":true,"custom_pricing":true,"multiplier":"1",
        "input_tier":cost["input_tier"]}});
    cases.valid::<DesktopCommand>(model.clone())?;
    model["model"]["input_tier"]["starts_at"] = json!(4294967296_u64);
    cases.invalid::<DesktopCommand>(model);
    let mut invalid = cost.clone();
    invalid["input_tier"]["input_price"] = json!(1.5);
    cases.invalid::<CostSnapshot>(invalid);
    cost["original_cost"] = json!("0.00000000000000000000000000001");
    cost["display_cost"] = json!("9007199254740993.00000001");
    cost["price_effective_from_ms"] = json!(u64::MAX.to_string());
    cases.valid::<CostSnapshot>(cost.clone())?;
    cost["original_cost"] = json!(0.01);
    cases.invalid::<CostSnapshot>(cost);
    cases.valid::<HistoryPage>(json!({"session_id":"旧会话", "turns":[{
        "number":1,"user_text":"问题", "assistant_text":"答\n案", "future":true,
        "artifacts":[{"call_id":"c", "kind":"Tool", "body":{"type":"Inline", "text":"预览"}},
                     {"call_id":"d", "kind":"Diff", "body":{"type":"External", "blob":{
                         "hash":"ref", "bytes":"50000000", "media_type":"text/x-diff", "preview":"摘要"}}}]
    }]}))?;
    for after in [
        json!(null),
        json!("0"),
        json!("9007199254740993"),
        json!(u64::MAX.to_string()),
    ] {
        cases.valid::<SessionCursor>(json!({"session_id":"s","after":after}))?;
    }
    cases.valid::<EventQuery>(json!({"session_id":"s", "after":"10", "limit":50}))?;
    cases.valid::<Subscribe>(json!({"cursor":{"session_id":"s", "after":null}}))?;
    cases.valid::<Subscribe>(json!({"cursor":{"session_id":"s", "after":"9007199254740993"}}))?;
    cases.invalid::<Subscribe>(json!({"cursor":{"session_id":"s"}, "before":1}));
    let provider = json!({"id":"p","name":"本机","format":"OpenAiCompatible","base_url":"https://example.invalid","enabled":true});
    let model = json!({"provider_id":"p","model_id":"m","display_name":"模型","multiplier":"1.00000001","input_price":"0.25","cache_read_price":"0.00000001","context_limit":u32::MAX,"enabled":true});
    let reference = json!({"provider_id":"p","model_id":"m"});
    let routing = json!({"executor":reference,"planner":reference});
    let settings = json!({"providers":[provider],"models":[model],"routing":routing,"left_width":248,"right_width":320});
    cases.valid::<DesktopCommand>(json!({"type":"SaveProvider","provider":provider}))?;
    cases.valid::<DesktopCommand>(json!({"type":"SaveModel","model":model}))?;
    cases.valid::<DesktopCommand>(json!({"type":"SetRouting","routing":routing}))?;
    for mixed in [
        json!({"planner":reference, "executor_cli":"local", "summarizer_cli":"memo"}),
        json!({"planner_cli":"local", "executor":reference, "summarizer":reference}),
        json!({"planner_cli":"local", "executor_cli":"worker"}),
    ] {
        cases.valid::<DesktopCommand>(json!({"type":"SetRouting","routing":mixed}))?;
    }
    for budget in [
        json!({}),
        json!({"context_warn_percent":70,"session_budget_usd_micros":"1",
               "daily_budget_usd_micros":u64::MAX.to_string(),"confirm_before_over_budget":false}),
    ] {
        cases.valid::<DesktopCommand>(json!({"type":"SetBudgetConfig","budget":budget}))?;
        let mut updated = settings.clone();
        updated["budget"] = budget;
        cases.valid::<DesktopReply>(json!({"type":"Settings","settings":updated}))?;
    }
    for invalid in [
        json!({"context_warn_percent":256}),
        json!({"confirm_before_over_budget":null}),
        json!({"session_budget_usd_micros":"-1"}),
        json!({"daily_budget_usd_micros":"18446744073709551616"}),
    ] {
        cases.invalid::<DesktopCommand>(json!({"type":"SetBudgetConfig","budget":invalid}));
    }
    cases.valid::<DesktopCommand>(json!({"type":"GetBudgetSummary"}))?;
    cases.valid::<DesktopCommand>(json!({"type":"GetBudgetSummary","session_id":"chat-1"}))?;
    cases.valid::<DesktopReply>(json!({"type":"BudgetSummary","session_id":"chat-1",
        "summary":{"session_usd_micros":"0","daily_usd_micros":"9007199254740993",
        "session_has_unknown_cost":false,"daily_has_unknown_cost":true}}))?;
    for compression in [
        json!({}),
        json!({"auto_enabled":false,"threshold_tokens":200_000}),
        json!({"threshold_percent":75}),
    ] {
        cases
            .valid::<DesktopCommand>(json!({"type":"SetCompression","compression":compression}))?;
        let mut updated = settings.clone();
        updated["compression"] = compression;
        cases.valid::<DesktopReply>(json!({"type":"Settings","settings":updated}))?;
    }
    for invalid in [
        json!({"auto_enabled":null}),
        json!({"threshold_percent":256}),
        json!({"threshold_tokens":-1}),
    ] {
        cases.invalid::<DesktopCommand>(json!({"type":"SetCompression","compression":invalid}));
    }
    for command in ["CompactContext", "CompactionStatus"] {
        cases.valid::<DesktopCommand>(json!({"type":command,"session_id":"chat-1"}))?;
        cases.invalid::<DesktopCommand>(
            json!({"type":command,"session_id":"chat-1","prompt":"extra"}),
        );
    }
    for state in ["Running", "Completed", "Partial", "Empty", "Failed"] {
        cases.valid::<DesktopReply>(json!({"type":"ContextCompaction","state":state}))?;
    }
    cases.valid::<DesktopCommand>(
        json!({"type":"SelectModel","session_id":"chat-1","model":reference}),
    )?;
    cases.invalid::<DesktopCommand>(
        json!({"type":"SelectModel","session_id":"chat-1","model":model}),
    );
    cases.valid::<DesktopReply>(json!({"type":"Settings","settings":settings}))?;
    let server = json!({"id":"calc","workspace_id":1,"program":"/trusted/calculator","arguments":["--stdio"],"read_only":false});
    cases.valid::<DesktopCommand>(json!({"type":"McpServers"}))?;
    cases.valid::<DesktopCommand>(json!({"type":"InspectMcpServer","id":"calc"}))?;
    cases.valid::<DesktopCommand>(
        json!({"type":"SetMcpToolPolicy","server_id":"calc","disabled_tools":["reset"]}),
    )?;
    cases.invalid::<DesktopCommand>(json!({"type":"SetMcpToolPolicy","server_id":"calc"}));
    cases.invalid::<DesktopCommand>(
        json!({"type":"InspectMcpServer","id":"calc","endpoint":"other"}),
    );
    cases.valid::<DesktopReply>(json!({"type":"McpServerHealth","health":{
        "id":"calc","status":"Online","latency_ms":12,"tool_count":2,"disabled_tools":["reset"],
        "tools":[{"name":"sum","description":"求和","read_only_hint":true,"enabled":true},
                 {"name":"reset","enabled":false}]
    }}))?;
    for status in ["Offline", "ConfigError", "PendingApproval"] {
        cases.valid::<DesktopReply>(json!({"type":"McpServerHealth","health":{
            "id":"calc","status":status,"last_error":"暂时不可用"
        }}))?;
    }
    for latency in [json!(-1), json!(1.5), json!("12")] {
        cases.invalid::<DesktopReply>(json!({"type":"McpServerHealth","health":{
            "id":"calc","status":"Online","latency_ms":latency
        }}));
    }
    cases.valid::<DesktopCommand>(json!({"type":"RegisterMcp","server":server}))?;
    cases
        .valid::<DesktopCommand>(json!({"type":"ResolveMcp","request_id":"r","approved":false}))?;
    cases.valid::<DesktopCommand>(json!({"type":"RemoveMcp","id":"calc"}))?;
    cases.invalid::<DesktopCommand>(json!({"type":"RegisterMcp","server":server,"approved":true}));
    cases.valid::<DesktopReply>(json!({"type":"McpApproval","request_id":"r","server":server,"digest":"digest","risk":"本机进程","expires_at_ms":u64::MAX.to_string()}))?;
    cases.valid::<DesktopReply>(json!({"type":"McpServers","servers":[server]}))?;
    let sse = json!({"id":"local","program":"","arguments":[],"read_only":false,
        "endpoint":"http://[::1]:8765/sse"});
    cases.valid::<DesktopCommand>(json!({"type":"RegisterMcp","server":sse}))?;
    cases.valid::<DesktopReply>(json!({"type":"McpApproval","request_id":"s","server":sse,
        "digest":"digest","risk":"本机回环","expires_at_ms":u64::MAX.to_string()}))?;
    cases.valid::<DesktopReply>(json!({"type":"McpServers","servers":[server,sse]}))?;
    for (field, value) in [
        ("endpoint", json!(123)),
        ("endpoint", json!([])),
        ("arguments", json!(null)),
        ("program", json!(false)),
        ("transport", json!("other")),
    ] {
        let mut malformed = sse.clone();
        malformed[field] = value;
        cases.invalid::<DesktopCommand>(json!({"type":"RegisterMcp","server":malformed}));
        cases.invalid::<DesktopReply>(json!({"type":"McpServers","servers":[malformed]}));
    }
    cases.valid::<DesktopCommand>(json!({"type":"PromptTemplates","workspace_id":1}))?;
    cases.valid::<DesktopReply>(json!({"type":"PromptTemplates","templates":[{"name":"review","content":"请审阅","workspace_id":1}]}))?;
    let bindings = json!([{"action":"search","chord":"Ctrl+K"}]);
    cases.valid::<DesktopCommand>(json!({"type":"SetShortcuts","shortcuts":bindings}))?;
    cases.valid::<DesktopCommand>(json!({"type":"SetShortcuts"}))?;
    cases.invalid::<DesktopCommand>(
        json!({"type":"SetShortcuts","shortcuts":[{"action":"search"}]}),
    );
    let mut custom = settings.clone();
    custom["shortcuts"] = bindings;
    cases.valid::<DesktopReply>(json!({"type":"Settings","settings":custom}))?;
    cases.valid::<DesktopReply>(json!({"type":"ProviderStatus","status":401}))?;
    cases.valid::<DesktopCommand>(json!({"type":"FetchModels","provider_id":"p"}))?;
    cases.valid::<DesktopReply>(
        json!({"type":"Models","models":[{"model_id":"m","display_name":"模型"}]}),
    )?;
    cases.valid::<DesktopCommand>(
        json!({"type":"QueueFollowUp","session_id":"chat-1","prompt":"继续"}),
    )?;
    cases.valid::<DesktopCommand>(json!({"type":"QueueFollowUp","session_id":"chat-1","prompt":"查看","mode":"Ask","attachments":[{"turn_id":"draft","image_id":"a"}]}))?;
    cases.invalid::<DesktopCommand>(json!({"type":"QueueFollowUp","session_id":"chat-1","prompt":"查看","attachments":[{"path":"a"}]}));
    cases.valid::<DesktopCommand>(
        json!({"type":"CancelQueuedFollowUp","session_id":"chat-1","queue_id":"q"}),
    )?;
    for command in ["GetFollowUpQueue", "ClearFollowUpQueue", "ForkSession"] {
        cases.valid::<DesktopCommand>(json!({"type":command,"session_id":"chat-1"}))?;
    }
    let queue = json!({"session_id":"chat-1","entries":[{"queue_id":"q","position":1,"preview":"继续","created_at_ms":"123"}]});
    cases.valid::<EventPage>(json!({"head":"1","events":[],"follow_up_queue":queue}))?;
    cases.valid::<DesktopReply>(json!({"type":"FollowUpQueue","queue_id":"q","queue":queue}))?;
    cases.valid::<DesktopCommand>(
        json!({"type":"ForkSession","session_id":"chat-1","up_to_turn_number":2,"title":"分支"}),
    )?;
    cases.valid::<DesktopReply>(json!({"type":"Created","session":{"session_id":"chat-2","label":"分支","after":"1","parent_session_id":"chat-1","forked_from_turn":2}}))?;
    cases.valid::<DesktopCommand>(json!({"type":"Create"}))?;
    cases.valid::<DesktopCommand>(json!({"type":"Create","workspace_id":7}))?;
    let root_path = "/workspace/示例";
    cases.valid::<DesktopCommand>(json!({"type":"AddWorkspace","root_path":root_path}))?;
    cases.valid::<DesktopCommand>(json!({"type":"WorkspaceStatus","workspace_id":7}))?;
    cases.valid::<DesktopCommand>(json!({"type":"ProbeCliEngines"}))?;
    for kind in ["Codex", "ClaudeCode", "Antigravity", "Custom"] {
        let profile =
            json!({"id":"local","name":"Local","kind":kind,"program":"cli","enabled":true});
        cases.valid::<DesktopCommand>(json!({"type":"SaveCliEngineProfile","profile":profile}))?;
        let mut configured = settings.clone();
        configured["cli_engines"] = json!([profile]);
        cases.valid::<DesktopReply>(json!({"type":"Sessions","settings":configured,
            "sessions":[{"session_id":"chat-1","label":"示例","after":"0","cli":true,"cli_engine_id":"local"}]}))?;
        configured["routing"] = json!({"planner_cli":"local","executor":reference});
        configured["budget"] = json!({"daily_budget_usd_micros":u64::MAX.to_string()});
        cases.valid::<DesktopReply>(json!({"type":"Settings","settings":configured}))?;
        cases.valid::<DesktopReply>(json!({"type":"DetectedCliEngines","engines":[{
            "kind":kind,"name":"Local","available":true,"program_path":"cli","version_hint":"1.0.0"
        }]}))?;
    }
    cases.valid::<DesktopCommand>(json!({"type":"RemoveCliEngineProfile","id":"local"}))?;
    for id in [json!("local"), Value::Null] {
        cases.valid::<DesktopCommand>(
            json!({"type":"SelectSessionCliEngine","session_id":"chat-1","profile_id":id}),
        )?;
    }
    cases.valid::<DesktopCommand>(json!({"type":"GetWorkspaceRuntimeEnv","workspace_id":7}))?;
    cases.invalid::<DesktopCommand>(json!({"type":"SetWorkspaceRuntimeEnv","workspace_id":7}));
    cases.invalid::<WorkspaceRuntimeEnv>(json!({"type":"Native","image":"ubuntu"}));
    cases.invalid::<WorkspaceRuntimeEnv>(
        json!({"type":"Docker","image":"ubuntu","read_only_rootfs":null}),
    );
    cases.invalid::<DesktopCommand>(json!({"type":"SetWorkspaceRuntimeEnv","workspace_id":7,
               "env":{"type":"Docker","image":"ubuntu","network_disabled":0}}));
    cases.invalid::<WorkspaceRuntimeEnv>(
        json!({"type":"Docker","image":"ubuntu","network_disabled":null}),
    );
    cases.invalid::<WorkspaceRuntimeEnv>(
        json!({"type":"Docker","image":"ubuntu","privileged":true}),
    );
    cases.invalid::<WorkspaceRuntimeEnv>(json!({"type":"Wsl2","distro":"Ubuntu","args":[]}));
    for env in [
        json!({"type":"Native"}),
        json!({"type":"Wsl2","distro":"Ubuntu-24.04"}),
        json!({"type":"Docker","image":"ubuntu"}),
        json!({"type":"Docker","image":"ubuntu","network_disabled":false}),
        json!({"type":"Docker","image":"ubuntu","read_only_rootfs":true}),
        json!({"type":"Docker","image":"ubuntu:24.04","network_disabled":true,"read_only_rootfs":true}),
    ] {
        cases.valid::<WorkspaceRuntimeEnv>(env.clone())?;
        cases.valid::<DesktopCommand>(
            json!({"type":"SetWorkspaceRuntimeEnv","workspace_id":7,"env":env}),
        )?;
        cases.valid::<DesktopReply>(
            json!({"type":"WorkspaceRuntimeEnv","workspace_id":7,"env":env}),
        )?;
    }
    cases.valid::<DesktopCommand>(json!({"type":"SelectCli","session_id":"chat-1"}))?;
    for enabled in [true, false] {
        cases.valid::<DesktopCommand>(
            json!({"type":"SelectPlanner","session_id":"chat-1","enabled":enabled}),
        )?;
        cases.valid::<DesktopReply>(json!({"type":"Sessions","settings":settings,
            "sessions":[{"session_id":"chat-1","label":"编排","after":"0","planner":enabled}]}))?;
    }
    cases.invalid::<DesktopCommand>(json!({"type":"SelectPlanner","session_id":"chat-1"}));
    cases.invalid::<DesktopCommand>(
        json!({"type":"SelectPlanner","session_id":"chat-1","enabled":1}),
    );
    cases.valid::<DesktopCommand>(
        json!({"type":"SendCli","session_id":"chat-1","turn_id":"t","prompt":"检查"}),
    )?;
    for field in ["program", "args", "command", "mode", "role"] {
        cases.invalid::<DesktopCommand>(json!({"type":"SendCli","session_id":"chat-1","turn_id":"t","prompt":"检查", (field):"unknown"}));
    }
    cases.valid::<DesktopReply>(json!({"type":"Sessions","settings":settings,
        "workspaces":[{"workspace_id":7,"root_path":root_path,"name":"示例","alias":"桌面工程","cli":{"kind":"Cli","modes":["Ask"],"can_pause":false,"can_resume":false,"can_intercept_effects":false}}],
        "sessions":[{"session_id":"chat-1","workspace_id":7,"label":"示例","after":"0","cli":true}]}))?;
    let workspace = json!({"workspace_id":7,"root_path":root_path,"name":"示例"});
    cases.valid::<DesktopReply>(json!({"type":"WorkspaceAdded","workspace":workspace}))?;
    cases.valid::<DesktopReply>(json!({"type":"WorkspaceStatus","branch":"feature/a"}))?;
    cases.valid::<DesktopReply>(json!({"type":"WorkspaceStatus","branch":null,"direct":true}))?;
    cases.valid::<DesktopReply>(json!({"type":"Changes","files":[],"next_before":null}))?;
    cases.valid::<DesktopCommand>(json!({"type":"ListSessionSnapshots","session_id":"chat-1"}))?;
    for backup in [Some("rollback-1"), None] {
        cases.valid::<DesktopReply>(
            json!({"type":"SnapshotRestored","backup_snapshot_id":backup}),
        )?;
    }
    for kind in ["PreviewSnapshotDiff", "RestoreSnapshot"] {
        cases.valid::<DesktopCommand>(
            json!({"type":kind,"session_id":"chat-1","snapshot_id":"s"}),
        )?;
        cases.invalid::<DesktopCommand>(json!({"type":kind,"snapshot_id":"s"}));
        cases.invalid::<DesktopCommand>(
            json!({"type":kind,"session_id":"chat-1","snapshot_id":"s","path":"override"}),
        );
    }
    cases.valid::<DesktopReply>(
        json!({"type":"SessionSnapshots","truncated":false,"snapshots":[{
            "session_id":"chat-1","turn_id":"edit","snapshot_id":"s","relative_path":"文件.txt",
            "created_at_ms":"1720000000000","existed_before":false,"size_bytes":"0"
        }]}),
    )?;
    cases.valid::<DesktopReply>(json!({"type":"SnapshotDiff","preview":{
        "snapshot_id":"s","relative_path":"文件.txt","unified_diff":"--- a/文件.txt\n+++ /dev/null\n",
        "has_conflicts_or_drifted":true,"current_exists":true
    }}))?;
    cases.valid::<DesktopCommand>(
        json!({"type":"CheckWorktree","session_id":"chat-1","turn_id":"edit"}),
    )?;
    cases.invalid::<DesktopCommand>(
        json!({"type":"CheckWorktree","session_id":"chat-1","turn_id":"edit","path":"elsewhere"}),
    );
    let mut check = json!({
        "type":"WorktreeCheck","session_id":"chat-1","number":2,
        "worktree":{"turn_id":"edit","path":"任务 目录","branch":"flint/task-1",
            "base_commit":"a".repeat(40),"verified":true},
        "files":[{"path":"a.txt","matches":true},{"path":"中文.txt","matches":false}]
    });
    cases.valid::<DesktopReply>(check.clone())?;
    check["files"][0]["matches"] = json!("true");
    cases.invalid::<DesktopReply>(check);
    cases.valid::<DesktopCommand>(json!({"type":"Undo","session_id":"chat-1","turn_id":"edit"}))?;
    cases.valid::<DesktopCommand>(json!({"type":"Redo","session_id":"chat-1","turn_id":"edit"}))?;
    cases.invalid::<DesktopCommand>(
        json!({"type":"Redo","session_id":"chat-1","turn_id":"edit","force":true}),
    );
    cases.valid::<DesktopReply>(json!({
        "type":"Changes","files":[{"turn_id":"edit","number":2,"path":"a.txt","undone":false,
            "diff":{"call_id":"diff-1","kind":"Diff","body":{"type":"Inline","text":"新增"}}}],
        "next_before":2,"worktrees":[{"turn_id":"edit","path":"任务 目录",
            "branch":"flint/task-1","base_commit":"a".repeat(40),"verified":false}]
    }))?;
    cases.valid::<DesktopReply>(json!({
        "type":"Changes","files":[{"turn_id":"edit","number":2,"path":"a.txt","undone":true,"can_redo":true,
            "diff":{"call_id":"diff-1","kind":"Diff","body":{"type":"Inline","text":"新增"}}}],
        "next_before":null
    }))?;
    cases.valid::<DesktopReply>(json!({"type":"Sessions","settings":settings,"workspaces":[workspace],"sessions":[{"session_id":"chat-1","workspace_id":7,"label":"示例","after":"0"}]}))?;
    for effort in ["off", "low", "medium", "high", "xhigh"] {
        cases.valid::<DesktopCommand>(json!({"type":"SelectModel","session_id":"chat-1","model":{"provider_id":"p","model_id":"m","reasoning_effort":effort}}))?;
    }
    cases.invalid::<DesktopCommand>(json!({"type":"SelectModel","session_id":"chat-1","model":{"provider_id":"p","model_id":"m","reasoning_effort":"auto"}}));
    cases.valid::<DesktopCommand>(
        json!({"type":"Send","session_id":"chat-1","turn_id":"t","role":"Planner","prompt":"你好"}),
    )?;
    cases.valid::<DesktopCommand>(
        json!({"type":"Send","session_id":"chat-1","turn_id":"t","role":"Executor","mode":"FullAuto","prompt":"自动优化"}),
    )?;
    cases.valid::<Payload>(
        json!({"type":"ToolStarted","call_id":"c-1","tool":"read_lines","detail":"src/main.rs #L1-20"}),
    )?;
    cases.invalid::<DesktopCommand>(json!({"type":"Create","path":"other"}));
    cases.valid::<DesktopReply>(json!({"type":"Sessions","settings":settings,"sessions":[{"session_id":"chat-2","label":"当前","after":"0","model":reference},{"session_id":"chat-1","label":"新会话","after":u64::MAX.to_string()}]}))?;
    cases.valid::<DesktopReply>(json!({"type":"Accepted"}))?;
    cases.valid::<DesktopCommand>(
        json!({"type":"ReadTerminal","session_id":"s","turn_id":"t","after":"9007199254740993"}),
    )?;
    cases.invalid::<DesktopCommand>(
        json!({"type":"ReadTerminal","session_id":"s","turn_id":"t","after":0}),
    );
    cases.invalid::<DesktopCommand>(json!({"type":"ReadTerminal","session_id":"s","turn_id":"t","after":"0","command":"unknown"}));
    cases.valid::<DesktopReply>(json!({"type":"TerminalPage","text":"中文\n","next":u64::MAX.to_string(),"dropped":"10","more":false}))?;
    cases.valid::<DesktopReply>(json!({"type":"NoTerminal"}))?;
    cases.valid::<HistoryQuery>(json!({"session_id":"s", "before":u32::MAX, "limit":50}))?;
    cases.valid::<BackendError>(json!({"type":"CursorExpired", "earliest":"9007199254740993"}))?;
    cases.valid::<BackendControl>(
        json!({"type":"Reply", "task_id":"t", "request_id":"r", "approved":false}),
    )?;
    cases.valid::<BackendCapabilities>(json!({"kind":"Cli", "modes":["Ask","Plan"],
        "can_pause":true, "can_resume":false, "can_intercept_effects":false}))?;
    cases.valid::<WorktreeJob>(
        json!({"prompt":"测试", "writes":[{"name":"示例", "text":"内容"}]}),
    )?;
    cases.valid::<TrialReport>(json!({"task_id":"t", "target":"文件", "result":"Preserved",
        "state":"FailedCheck", "check_exit":i32::MIN}))?;
    let mut trace = json!({"times":[0.5],"counts":[u32::MAX], "switches":[], "longTasks":[[2.5,3.5]],
        "startMs":"9007199254740993", "endMs":u64::MAX.to_string(), "tokens":3200, "first":[1], "reversals":[2]});
    cases.valid::<RenderTrace>(trace.clone())?;
    trace["longTasks"] = json!([[1, 2, 3]]);
    cases.invalid::<RenderTrace>(trace);
    let base = "中".repeat(1365);
    cases.valid::<InlineText>(json!(base))?;
    cases.valid::<InlineText>(json!(format!("{base}a")))?;
    cases.invalid::<InlineText>(json!(format!("{base}ab")));
    for value in [
        "-1",
        "+1",
        "01",
        " 42",
        "1.5",
        "18446744073709551616",
        "",
        "1\n",
        "３",
    ] {
        cases.invalid::<WireU64>(json!(value));
    }
    cases.invalid::<WireU64>(json!(9007199254740993_u64));
    cases.invalid::<EventQuery>(json!({"session_id":"s","limit":1}));
    cases.invalid::<EventQuery>(json!({"session_id":"s","limit":1,"after":null}));
    cases.invalid::<EventQuery>(json!({"session_id":"s","limit":1,"after":"0","before":1}));
    cases.invalid::<HistoryQuery>(json!({"session_id":"s","limit":1,"path":"other"}));
    for limit in [json!(-1), json!(4294967296_u64), json!(1.5), json!("1")] {
        cases.invalid::<HistoryQuery>(json!({"session_id":"s","limit":limit}));
    }
    cases.invalid::<Payload>(json!({"type":"FutureEvent"}));
    cases.invalid::<Payload>(json!({"type":"TaskStateChanged", "state":"FutureState"}));
    cases.invalid::<BackendControl>(json!({"type":"Reply", "task_id":"t", "approved":true}));
    cases.invalid::<WorktreeJob>(
        json!({"prompt":"p", "writes":[{"name":"n","text":"t","path":"other"}]}),
    );
    let bytes = dart_round_trip(&serde_json::to_vec(&cases.requests)?)?;
    let (echoes, query, cursor, control, event): (
        Vec<Value>,
        HistoryQuery,
        SessionCursor,
        BackendControl,
        EventDelta,
    ) = serde_json::from_slice(&bytes)?;
    assert_eq!(echoes.len(), cases.expected.len());
    for (i, (echo, expected)) in echoes.iter().zip(&cases.expected).enumerate() {
        assert!(
            echo == expected,
            "Dart disagreed on {} sample {i}",
            cases.requests[i].0
        );
        // Deserialize the actual Dart output, including legacy registrations
        // normalized by Dart, back into the original Rust wire types.
        if !echo.is_null() {
            let back = match cases.requests[i].0 {
                "DesktopCommand" => to_value(DesktopCommand::deserialize(echo)?)?,
                "DesktopReply" => to_value(DesktopReply::deserialize(echo)?)?,
                _ => continue,
            };
            assert!(back == *expected, "Rust disagreed on Dart sample {i}");
        }
    }
    assert_eq!(
        query,
        HistoryQuery {
            session_id: "会话".into(),
            before: Some(1951),
            limit: 50
        }
    );
    assert_eq!(
        cursor,
        SessionCursor {
            session_id: "会话".into(),
            after: Some(WireU64(u64::MAX))
        }
    );
    assert_eq!(
        control,
        BackendControl::Reply {
            task_id: "t".into(),
            request_id: "r".into(),
            approved: false
        }
    );
    assert_eq!(
        event,
        EventDelta {
            event_id: "e".into(),
            session_id: "会话".into(),
            task_id: "t".into(),
            turn_id: "n".into(),
            sequence: WireU64(9007199254740993),
            timestamp: WireU64(u64::MAX),
            payload: Payload::TextDelta {
                text: "中文\n🪨".into()
            },
        }
    );
    Ok(())
}
