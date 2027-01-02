//! Deterministic task routing and strictly loopback model planning.
use anyhow::{ensure, Context, Result};
use ghost_core::Action;
use serde_json::{json, Value};
use std::{io::Read, path::Path, time::Duration};

/// Translate a task into a bounded action plan. Execution policy belongs to the caller.
pub trait ModelBackend {
    /// Return typed actions or fail without executing anything.
    fn plan(&self, task: &str) -> Result<Vec<Action>>;
}
/// Pattern router for common, unambiguous requests.
pub struct FastPathRouter;
impl FastPathRouter {
    /// Return a local action without contacting a model.
    pub fn route(&self, task: &str) -> Option<Action> {
        let t = task.trim();
        let arg = |prefix: &str| {
            t.strip_prefix(prefix)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        if matches!(t, "status" | "workspace status" | "trạng thái" | "ls") {
            return Some(Action::RunShell {
                command: "ls -la".into(),
            });
        }
        if matches!(t, "pwd" | "whoami") {
            return Some(Action::RunShell { command: t.into() });
        }
        if let Some(cmd) = arg("shell:") {
            return Some(Action::RunShell {
                command: cmd.into(),
            });
        }
        if let Some(p) = arg("open file ")
            .or_else(|| arg("read "))
            .or_else(|| arg("mở file "))
        {
            return Some(Action::ReadFile { path: p.into() });
        }
        if let Some(a) = arg("open app ").or_else(|| arg("mở ứng dụng ")) {
            return Some(Action::UiFocus { app: a.into() });
        }
        if let Some(port) = arg("check port ")
            .or_else(|| arg("port "))
            .or_else(|| arg("kiểm tra cổng "))
        {
            let p = port.parse::<u16>().ok().filter(|p| *p != 0)?;
            return Some(Action::RunShell {
                command: format!("/usr/sbin/lsof -nP -iTCP:{p} -sTCP:LISTEN"),
            });
        }
        if let Some(p) = arg("clean log ").or_else(|| arg("dọn log ")) {
            if Path::new(p).extension()?.to_str()? == "log" {
                return Some(Action::DeleteFile { path: p.into() });
            }
        }
        None
    }
}
/// Offline scripted plans, enabled only by explicit selection or the isolated demo.
pub struct MockBackend;
impl ModelBackend for MockBackend {
    fn plan(&self, task: &str) -> Result<Vec<Action>> {
        let write = |path: &str, content: &str| Action::WriteFile {
            path: path.into(),
            content: content.into(),
        };
        Ok(match task {
            "accident" | "demo" => vec![
                write("README.md", "# Updated project\n"),
                Action::DeleteFile {
                    path: "src/main.rs".into(),
                },
            ],
            "write" => vec![write("ghost.txt", "Hello from GhostOS!\n")],
            "delete" => vec![Action::DeleteFile {
                path: "src/main.rs".into(),
            }],
            "fail" => vec![Action::RunShell {
                command: "false".into(),
            }],
            _ => vec![Action::RunShell {
                command: "pwd".into(),
            }],
        })
    }
}
/// HTTP client for a local Ollama or llama.cpp OpenAI-compatible endpoint.
pub struct LocalOpenAiClient {
    url: String,
    model: String,
    extended: bool,
}
impl LocalOpenAiClient {
    /// Accept only a literal loopback socket and fixed /v1 API path.
    pub fn new(base: &str, model: &str) -> Result<Self> {
        let id = model.to_ascii_lowercase();
        ensure!(
            !id.is_empty()
                && !id.contains(":cloud")
                && !id.ends_with("-cloud")
                && !id.contains("ollama.com/")
                && !id.contains("://")
                && !id.chars().any(char::is_whitespace),
            "expected a local model name"
        );
        let socket = base
            .trim_end_matches('/')
            .strip_prefix("http://")
            .and_then(|s| s.strip_suffix("/v1"))
            .context("use http://127.0.0.1:PORT/v1")?;
        let addr: std::net::SocketAddr = socket.parse()?;
        ensure!(
            addr.ip() == std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST) && addr.port() != 0,
            "only 127.0.0.1 endpoints are supported"
        );
        Ok(Self {
            url: format!("http://{addr}/v1/chat/completions"),
            model: model.into(),
            extended: false,
        })
    }
    /// Allow the planner to propose shell, delete and UI operations. Policy still applies.
    pub fn extended(mut self, enable: bool) -> Self {
        self.extended = enable;
        self
    }
}
fn plan_schema(extended: bool) -> Value {
    let variants = [
        ("WriteFile", vec!["path", "content"]),
        ("ReadFile", vec!["path"]),
        ("DeleteFile", vec!["path"]),
        ("RunShell", vec!["command"]),
        ("UiFocus", vec!["app"]),
        ("UiClick", vec!["title"]),
        ("UiType", vec!["text"]),
    ];
    let options:Vec<_>=variants.into_iter().take(if extended{7}else{2}).map(|(op,fields)|{
        let mut props=json!({"op":{"type":"string","enum":[op]}});
        let mut required=vec!["op"];
        for key in fields { props[key]=json!({"type":"string"});required.push(key); }
        json!({"type":"object","properties":props,"required":required,"additionalProperties":false})
    }).collect();
    json!({"type":"array","minItems":1,"maxItems":32,"items":{"anyOf":options}})
}
/// Decode a reviewed JSON plan. Unknown operations and additional fields are rejected.
pub fn decode_plan(s: &str) -> Result<Vec<Action>> {
    ensure!(s.len() <= 1_048_576, "plan too large");
    let mut actions: Vec<Action> =
        serde_json::from_str(s).context("expected JSON array of typed actions")?;
    ensure!((1..=32).contains(&actions.len()), "expected 1..32 actions");
    let mut writes = std::collections::HashSet::new();
    for a in &mut actions {
        if let Action::ReadFile { path }
        | Action::WriteFile { path, .. }
        | Action::DeleteFile { path } = a
        {
            // JSON plans use either separator on Windows. Only translate
            // separators, so repeated separators and dot segments still fail.
            #[cfg(windows)]
            {
                let raw = path.to_str().context("non-UTF8 plan path")?;
                *path = raw.replace('/', "\\").into();
            }
            let normalized: std::path::PathBuf = path.components().collect();
            ensure!(
                path.file_name().is_some()
                    && normalized.as_os_str() == path.as_os_str()
                    && !path.components().any(|part| matches!(
                        part,
                        std::path::Component::CurDir | std::path::Component::ParentDir
                    ))
                    && !path.to_string_lossy().chars().any(char::is_control),
                "invalid or ambiguous plan path"
            );
        }
        if let Action::WriteFile { path, content } = a {
            ensure!(!content.is_empty(), "empty replacement refused");
            ensure!(
                writes.insert(path.to_string_lossy().to_lowercase()),
                "duplicate write to the same path"
            );
        }
    }
    Ok(actions)
}
fn parse_plan(response: &Value) -> Result<Vec<Action>> {
    let s = response
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .context("missing model response")?;
    ensure!(
        response
            .pointer("/choices/0/finish_reason")
            .is_none_or(|v| v == "stop"),
        "model response incomplete, refusing partial actions"
    );
    decode_plan(s)
}
fn validate_tools(actions: &[Action], extended: bool) -> Result<()> {
    ensure!(
        extended
            || actions
                .iter()
                .all(|a| matches!(a, Action::ReadFile { .. } | Action::WriteFile { .. })),
        "plan used tools outside the selected set"
    );
    Ok(())
}
impl ModelBackend for LocalOpenAiClient {
    fn plan(&self, task: &str) -> Result<Vec<Action>> {
        if !self.extended {
            let lower = task.trim().to_lowercase();
            ensure!(
                ![
                    "delete ", "remove ", "rm ", "sudo ", "xóa ", "xoá ", "click ", "bấm ", "curl "
                ]
                .iter()
                .any(|p| lower.starts_with(p)),
                "task requires extended tools. Review with --extended --mode plan"
            );
        }
        let agent = ureq::AgentBuilder::new()
            .try_proxy_from_env(false)
            .redirects(0)
            .timeout(Duration::from_secs(90))
            .build();
        let mut instructions=String::from("Convert the user request into a JSON array. File tools: WriteFile(path,content) creates or replaces a file, ReadFile(path) reads. Always use op key. Do not execute commands. Respond with just the necessary actions. Copy text verbatim, escaping newlines.");
        if self.extended {
            instructions.push_str(" Available extra operations for explicit requests: RunShell(command), DeleteFile(path), UiFocus(app), UiClick(title), UiType(text).");
        }
        let mut messages = vec![json!({"role":"system","content":instructions})];
        for (user, assistant) in [
            (
                "Write hello to a.txt",
                r#"[{"op":"WriteFile","path":"a.txt","content":"hello"}]"#,
            ),
            ("Đọc tệp b.txt", r#"[{"op":"ReadFile","path":"b.txt"}]"#),
            (
                "Tạo c.md chứa TEST rồi đọc tệp đó",
                r#"[{"op":"WriteFile","path":"c.md","content":"TEST"},{"op":"ReadFile","path":"c.md"}]"#,
            ),
        ] {
            messages.push(json!({"role":"user","content":user}));
            messages.push(json!({"role":"assistant","content":assistant}));
        }
        messages.push(json!({"role":"user","content":ghost_core::firewall::redact(task)}));
        let response=agent.post(&self.url).send_json(json!({
            "model":self.model,"temperature":0,"stream":false,"max_tokens":4096,
            "response_format":{"type":"json_schema","json_schema":{"name":"ghost_plan","strict":true,"schema":plan_schema(self.extended)}},
            "messages":messages
        })).context("local planning failed. Check ollama serve, ollama list and structured output support")?;
        ensure!(
            response.status() == 200,
            "local endpoint returned HTTP {}",
            response.status()
        );
        let mut data = Vec::new();
        response
            .into_reader()
            .take(1_048_577)
            .read_to_end(&mut data)?;
        ensure!(data.len() <= 1_048_576, "model response too large");
        let actions = parse_plan(&serde_json::from_slice(&data)?)?;
        validate_tools(&actions, self.extended)?;
        for a in &actions {
            if let Action::ReadFile { path }
            | Action::WriteFile { path, .. }
            | Action::DeleteFile { path } = a
            {
                ensure!(
                    path.is_relative()
                        && !ghost_core::reserved(path)
                        && !path
                            .components()
                            .any(|c| c == std::path::Component::ParentDir),
                    "model path outside permitted scope"
                );
            }
        }
        Ok(actions)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plan_paths_preserve_unicode_and_reject_ambiguity() -> Result<()> {
        let read = |path: &str| decode_plan(&json!([{"op":"ReadFile","path":path}]).to_string());
        let actions = read("src/新/lib.rs")?;
        let expected: std::path::PathBuf = ["src", "新", "lib.rs"].iter().collect();
        assert!(matches!(&actions[0], Action::ReadFile { path } if path == &expected));
        for bad in [
            "src//lib.rs",
            "src/./lib.rs",
            "src/../lib.rs",
            "src/lib.rs/",
            "src/\nlib.rs",
        ] {
            assert!(read(bad).is_err(), "{bad:?}");
        }
        #[cfg(windows)]
        {
            assert!(read(r"src\新\lib.rs").is_ok());
            assert!(read(r"src\/lib.rs").is_err());
            let duplicate = json!([
                {"op":"WriteFile","path":"src/File.rs","content":"first"},
                {"op":"WriteFile","path":r"SRC\file.rs","content":"second"}
            ]);
            assert!(decode_plan(&duplicate.to_string()).is_err());
        }
        Ok(())
    }
    #[test]
    fn refuses_incomplete_plans_and_cloud_models() {
        let response = json!({"choices":[{"finish_reason":"length","message":{"content":r#"[{"op":"ReadFile","path":"a"}]"#}}]});
        assert!(parse_plan(&response).is_err());
        for m in ["x:cloud", "x:70b-cloud", "https://server/model", ""] {
            assert!(LocalOpenAiClient::new("http://127.0.0.1:11434/v1", m).is_err());
        }
        for s in ["[]", "[{\"op\":\"Fake\"}]", "not JSON"] {
            assert!(decode_plan(s).is_err());
        }
        assert_eq!(
            plan_schema(true)["items"]["anyOf"].as_array().map(Vec::len),
            Some(7)
        );
    }
    #[test]
    fn model_capabilities_are_enforced_after_parsing() {
        let mixed = vec![
            Action::WriteFile {
                path: "a".into(),
                content: "v".into(),
            },
            Action::UiClick { title: "OK".into() },
        ];
        assert!(validate_tools(&mixed, false).is_err());
        assert!(validate_tools(&mixed, true).is_ok());
        assert_eq!(
            plan_schema(false)["items"]["anyOf"]
                .as_array()
                .map(Vec::len),
            Some(2)
        );
    }
    #[test]
    fn rejects_remote_endpoints() {
        for base in [
            "https://example.org/v1",
            concat!("http://127.0.0.1:22", "@host:3000/v1"),
            "http://192.0.2.1:80/v1",
            "http://0.0.0.0:11434/v1",
            "http://127.0.0.2:11434/v1",
        ] {
            assert!(LocalOpenAiClient::new(base, "test").is_err())
        }
        assert!(LocalOpenAiClient::new("http://127.0.0.1:11434/v1", "test").is_ok());
    }
    #[test]
    fn routes_without_model() {
        for task in [
            "open app Notes",
            "open file x",
            "check port 8080",
            "clean log app.log",
            "workspace status",
        ] {
            assert!(FastPathRouter.route(task).is_some())
        }
        assert!(FastPathRouter.route("port 80;rm x").is_none());
    }
    #[test]
    fn refuse_ambiguous_plan_paths() {
        for path in [
            "", ".", "a/.", "./b", "a/../b", "a/./b", "a//b", "b/", "a\nb",
        ] {
            let plan = json!([{"op":"WriteFile","path":path,"content":"new"}]);
            assert!(decode_plan(&plan.to_string()).is_err(), "{path:?}");
        }
    }
    #[test]
    fn strict_response() -> Result<()> {
        let reply = |s: &str| json!({"choices":[{"message":{"content":s}}]});
        assert_eq!(
            parse_plan(&reply(r#"[{"op":"ReadFile","path":"a"}]"#))?.len(),
            1
        );
        assert!(parse_plan(&reply(r#"[{"op":"ReadFile","path":"a","extra":true}]"#)).is_err());
        Ok(())
    }
}
