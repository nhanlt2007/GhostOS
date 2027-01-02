//! MCP stdio. One bounded JSON-RPC message per line. No console UI on stdout.
use super::*;
use serde_json::{json, Value};
use std::io::{BufRead, Read};

const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const LIMIT: u64 = 1_048_576;
fn catalog() -> Value {
    let mut tools = Vec::new();
    for (name,description) in [
 ("create_checkpoint","Save the managed workspace before making any external edits. Retain step for preview_diff."),
 ("list_timeline","List the most recent 256 events, oldest first. No file bodies."),
 ("preview_diff","Show the bounded, filtered diff from a saved checkpoint to current files."),
 ("rewind_to_step","Discard ALL subsequent edits, including manual changes. Requires host --allow-rewind, revision from preview_diff and confirm=true.") ]{
 let mut schema=json!({"type":"object","properties":{},"additionalProperties":false,"required":[]});
 if matches!(name,"preview_diff"|"rewind_to_step"){
 schema["properties"]["step"]=json!({"type":"integer","minimum":1});
 schema["required"]=json!(["step"]);
 }
 if name=="rewind_to_step"{
 schema["properties"]["confirm"]=json!({"type":"boolean","const":true});
 schema["properties"]["revision"]=json!({"type":"string","pattern":"^[0-9a-f]{64}$"});
 schema["required"]=json!(["step","confirm","revision"]);
 }
 tools.push(json!({"name":name,"description":description,"inputSchema":schema}));
 }
    json!({"tools":tools})
}
fn call(root: &Path, allow: bool, p: &Value) -> Result<Value> {
    let name = p["name"].as_str().context("missing tool")?;
    let empty = json!({});
    let args = p
        .get("arguments")
        .unwrap_or(&empty)
        .as_object()
        .context("expected object")?;
    let step = || {
        args.get("step")
            .and_then(Value::as_u64)
            .filter(|x| *x > 0)
            .context("positive step required")
    };
    let start = Instant::now();
    let mut out = match name {
        "create_checkpoint" if args.is_empty() => {
            let w = Workspace::lock(root, false)?;
            let (s, t) = checkpoint(&w)?;
            json!({"step":s.id,"cow":s.cow,"packed_base":s.packed_base(),"reuse":s.reused,"incremental":s.patch_files().is_some() && !s.reused,"checkpoint_ms":t.as_secs_f64()*1e3})
        }
        "list_timeline" if args.is_empty() => {
            let log = StateLedger::new(root).read()?;
            let events:Vec<_>=log.iter().skip(log.len().saturating_sub(256)).map(|r|json!({"step":r.step_id,"checkpoint":r.snapshot_id,"timestamp_ms":r.timestamp,"status":r.status,"action":printable(&tui::title(r)).chars().take(160).collect::<String>(),"elapsed_ms":r.ms(),"checkpoint_ms":r.timing.as_ref().filter(|_|r.action.is_some()).map(|t|t.checkpoint_ns as f64/1e6)})).collect();
            json!({"events":events,"total":log.len()})
        }
        "preview_diff" if args.len() == 1 => {
            let w = Workspace::lock(root, false)?;
            let s = w.inspect(step()?)?;
            let (files, revision) = s.delta()?;
            json!({"step":s.id,"revision":revision,"paths":files.len(),"diff":tui::diff(root,&s,&files)})
        }
        "rewind_to_step" if args.len() == 3 => {
            ensure!(
                allow && args.get("confirm") == Some(&Value::Bool(true)),
                "requires --allow-rewind and confirm=true"
            );
            let id = step()?;
            let digest = args
                .get("revision")
                .and_then(Value::as_str)
                .context("preview_diff revision required")?;
            ensure!(
                digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid revision"
            );
            let r = Workspace::lock(root, false)?.rewind_reviewed(id, digest)?;
            json!({"restored":r.snapshot_id,"paths":r.changed_files.len(),"verified":true})
        }
        _ => bail!("unknown tool or invalid arguments"),
    };
    out["elapsed_ms"] = json!(start.elapsed().as_secs_f64() * 1e3);
    Ok(out)
}
fn error(id: &Value, code: i32, msg: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":msg}})
}
#[derive(PartialEq)]
enum State {
    New,
    Initializing,
    Ready,
}
fn dispatch(root: &Path, allow: bool, state: &mut State, msg: Value) -> Option<Value> {
    let id = &msg["id"];
    let Some(method) = msg["method"].as_str().filter(|_| msg["jsonrpc"] == "2.0") else {
        return Some(error(&Value::Null, -32600, "Invalid Request"));
    };
    if msg.get("id").is_none() {
        if method == "notifications/initialized" && *state == State::Initializing {
            *state = State::Ready
        }
        return None;
    }
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        return Some(error(&Value::Null, -32600, "Invalid id"));
    }
    let params = &msg["params"];
    let result = match method {
        "initialize" if *state == State::New => {
            let Some(version) = params["protocolVersion"].as_str() else {
                return Some(error(id, -32602, "Missing protocolVersion"));
            };
            *state = State::Initializing;
            json!({"protocolVersion":if VERSIONS.contains(&version){version}else{VERSIONS[0]},"capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":"ghostos","version":env!("CARGO_PKG_VERSION")},"instructions":"Call create_checkpoint before editing. Preview changes with preview_diff and request human permission before rewind."})
        }
        "ping" => json!({}),
        _ if *state != State::Ready => return Some(error(id, -32002, "Initialize first")),
        "tools/list" => catalog(),
        "tools/call" => {
            if !params["name"].is_string()
                || params.get("arguments").is_some_and(|a| !a.is_object())
            {
                return Some(error(id, -32602, "Invalid params"));
            }
            let (failed, text) = match call(root, allow, params) {
                Ok(v) => (false, v.to_string()),
                Err(e) => (true, printable(&e.to_string())),
            };
            json!({"content":[{"type":"text","text":text}],"isError":failed})
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}
pub(super) fn serve(root: &Path, allow: bool) -> Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut state = State::New;
    loop {
        let mut buf = Vec::new();
        let n = input.by_ref().take(LIMIT + 1).read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        let response = if n as u64 > LIMIT {
            if !buf.ends_with(b"\n") {
                input.skip_until(b'\n')?;
            }
            Some(error(&Value::Null, -32600, "Input exceeds 1 MiB"))
        } else {
            match serde_json::from_slice(&buf) {
                Ok(msg) => dispatch(root, allow, &mut state, msg),
                Err(_) => Some(error(&Value::Null, -32700, "Parse error")),
            }
        };
        if let Some(value) = response {
            serde_json::to_writer(&mut output, &value)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
        if CANCEL.load(Ordering::SeqCst) {
            break;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lifecycle_and_validation() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let r = &tmp.path().canonicalize()?;
        let mut s = State::New;
        let mut rpc = |msg| dispatch(r, false, &mut s, msg);
        assert!(
            rpc(json!({"jsonrpc":"2.0","id":0,"method":"tools/list"})).context("response")?
                ["error"]
                .is_object()
        );
        let init=rpc(json!({"jsonrpc":"2.0","id":"a","method":"initialize","params":{"protocolVersion":"2025-06-18"}})).context("init")?;
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert!(rpc(json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
        assert_eq!(catalog()["tools"].as_array().context("tools")?.len(), 4);
        assert!(call(
            r,
            false,
            &json!({"name":"create_checkpoint","arguments":{"root":"/"}})
        )
        .is_err());
        let id = call(r, false, &json!({"name":"create_checkpoint"}))?["step"].clone();
        fs::write(r.join("a.txt"), "API_KEY=hidden\n")?;
        let v = call(
            r,
            false,
            &json!({"name":"preview_diff","arguments":{"step":id}}),
        )?;
        assert!(v.to_string().contains("REDACTED") && !v.to_string().contains("hidden"));
        let rewind = json!({"name":"rewind_to_step","arguments":{"step":id,"revision":v["revision"],"confirm":true}});
        assert!(call(r, false, &rewind).is_err());
        assert!(r.join("a.txt").exists());
        fs::write(r.join("later.txt"), "protect")?;
        assert!(call(r, true, &rewind).is_err());
        assert_eq!(fs::read_to_string(r.join("later.txt"))?, "protect");
        fs::remove_file(r.join("later.txt"))?;
        call(r, true, &rewind)?;
        assert!(!r.join("a.txt").exists());
        Ok(())
    }
}
