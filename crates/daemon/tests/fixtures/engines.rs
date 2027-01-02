//! Standalone native fixture. Never invokes an installed provider.
use std::{
    env, fs,
    io::{self, Read, Write},
    process::Command,
    thread,
    time::Duration,
};

fn main() -> io::Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args == ["--version"] {
        if env::current_exe()?.file_stem() == Some(std::ffi::OsStr::new("antigravity")) {
            thread::sleep(Duration::from_secs(45));
        }
        println!("fixture 1.2.3");
        return Ok(());
    }
    if args == ["child"] {
        let file = fs::File::create("child")?;
        file.lock()?;
        fs::write("ready", [])?;
        thread::sleep(Duration::from_secs(45));
        return Ok(());
    }
    if args == ["exit-early"] || args == ["stall"] {
        let mut child = Command::new(env::current_exe()?).arg("child").spawn()?;
        while !std::path::Path::new("ready").exists() {
            thread::sleep(Duration::from_millis(5));
        }
        if args == ["exit-early"] {
            std::process::exit(2);
        }
        child.wait()?;
        return Ok(());
    }
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    if args == ["plain"] {
        assert!(input.contains("without using any tools") && !input.contains("delegate_task"));
        print!("plain answer");
        return Ok(());
    }
    if input.contains("with memory") {
        assert_eq!(input.matches("matrix-note").count(), 1);
    }
    if args == ["planner"] {
        assert!(input.contains("delegate_task") && !input.contains("create_file"));
        let action = if input.contains("workspace_verified") {
            assert!(input.contains("你好") || input.contains("local report"));
            "reviewed"
        } else if input.contains("Outline recorded") {
            r#"{"tool":"delegate_task","arguments":{"description":"write the file","paths":["result.txt"],"outline_step_id":"edit"}}"#
        } else {
            r#"{"tool":"set_plan_outline","arguments":{"steps":[{"id":"edit","title":"Write result"},{"id":"check","title":"Review result"}]}}"#
        };
        print!("{action}");
        return Ok(());
    }
    if args == ["worker"] {
        if input.contains("read task") {
            assert!(!input.contains("create_file") && input.contains("read_only"));
            print!("read only report");
        } else {
            assert!(input.contains("Review result") && input.contains("write the file"));
            if input.contains("tool_call_id") {
                print!("local report");
            } else {
                print!("{}",r#"{"tool":"create_file","arguments":{"path":"result.txt","text":"via host"}}"#);
            }
        }
        return Ok(());
    }
    if args == ["command"] {
        assert!(input.contains("run_workspace_command") && !input.contains("delegate_task"));
        if input.contains("tool_call_id") {
            assert!(input.contains("checked-once"));
            print!("local report");
        } else {
            let python = if cfg!(windows) { "python" } else { "python3" };
            print!(r#"{{"tool":"run_workspace_command","arguments":{{"program":"{python}","args":["check.py"]}}}}"#);
        }
        return Ok(());
    }
    if args == ["memo"] {
        assert!(input.contains("Summarize") && !input.contains("create_file"));
        print!("local memo");
        return Ok(());
    }
    if args == ["broken"] { std::process::exit(2); }
    if args == ["wait"] {input = "cancel".into();}
    let codex = args.starts_with(&["exec".into(), "--json".into()]);
    let claude = args.starts_with(&["-p".into(), "--output-format".into(), "stream-json".into()]);
    let gemini = args.starts_with(&["--output-format".into(), "stream-json".into()]);
    assert!(codex || claude || gemini || args == ["--plain"] || args == ["wait"]);
    if input.trim() == "split" {
        println!(r#"{{"type":"thought","content":"author"}}"#);
        println!(r#"{{"type":"usage","input_tokens":1}}"#);
        println!(r#"{{"type":"thought","content":"ization"}}"#);
        for fragment in ["author", "ization"] {
            println!(r#"{{"type":"message","role":"assistant","content":"{fragment}"}}"#);
        }
        println!(r#"{{"type":"result"}}"#);
        return Ok(());
    }
    if input.contains("final-only") || input.contains("bad-frame") {
        println!(r#"{{"type":"message","role":"assistant","content":"intermediate"}}"#);
        if input.contains("bad-frame") {
            println!("{{");
        }
        println!(r#"{{"type":"result","result":"final reply"}}"#);
        return Ok(());
    }
    if input.trim() == "error" {
        println!(r#"{{"type":"tool_use","tool_id":"c","tool_name":"Read"}}"#);
        println!(r#"{{"type":"error","message":"fixture error"}}"#);
        return Ok(());
    }
    if input.trim() == "cancel" {
        // A normal TERM can stop the leader. The descendant must still
        // release its lock, even when it ignores TERM across exec.
        #[cfg(unix)]
        let mut child = Command::new("/bin/sh")
            .args(["-c", r#"trap '' TERM; exec "$1" child"#, "fixture"])
            .arg(env::current_exe()?)
            .spawn()?;
        #[cfg(windows)]
        let mut child = Command::new(env::current_exe()?).arg("child").spawn()?;
        while !std::path::Path::new("ready").exists() {
            thread::sleep(Duration::from_millis(5));
        }
        println!(r#"{{"type":"message","role":"assistant","content":"live\n"}}"#);
        io::stdout().flush()?;
        child.wait()?;
        return Ok(());
    }
    assert_eq!(input, "检查\n");
    let rows = if codex {
        r#"{"type":"item.completed","item":{"type":"reasoning","text":"思考"}}
{"type":"item.started","item":{"type":"command_execution","id":"c","command":"pwd"}}
{"type":"item.completed","item":{"type":"command_execution","id":"c","exit_code":0}}
{"type":"item.completed","item":{"type":"agent_message","text":"完成"}}
{"type":"turn.completed","usage":{"input_tokens":8,"output_tokens":3}}"#
    } else if claude {
        r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"思考"},{"type":"tool_use","id":"c","name":"Read"}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c","content":"ok"}]}}
{"type":"assistant","message":{"content":[{"type":"text","text":"完成"}]}}
{"type":"result","result":"完成","usage":{"input_tokens":8,"output_tokens":3}}"#
    } else if gemini {
        r#"{"type":"thought","content":"思考"}
{"type":"tool_use","tool_id":"c","tool_name":"Read"}
{"type":"tool_result","tool_id":"c","output":"ok"}
{"type":"message","role":"assistant","content":"完"}
{"type":"message","role":"assistant","content":"成"}
{"type":"result","stats":{"input":8,"output":3}}"#
    } else {
        "完成"
    };
    let mut out = io::stdout().lock();
    for bytes in rows.as_bytes().chunks(7) {
        out.write_all(bytes)?;
        out.flush()?;
    }
    Ok(())
}
