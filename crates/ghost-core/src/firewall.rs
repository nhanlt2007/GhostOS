//! Conservative boundary filters. Redact complete, bounded input before sending or displaying it.
use regex::Regex;
use std::sync::LazyLock;
const MASK: &str = "[REDACTED]";
static SECRET: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        r#"(?imx)
 (?:sk-|gh[pousr]_|github_pat_|xox[baprs]-)[a-z0-9._-]{4,}
 |(?:AKIA|ASIA)[A-Z0-9]{12,}
 |(?:bearer|basic)[\t\x20]+[a-z0-9.+/_=-]+
 |(?:https?://)[^\s/@]+:[^\s/@]+@
 |(?:[a-z0-9_.-]*(?:password|passwd|secret|token|api[_-]?key|access[_-]?key|authorization|private[_-]?key)[a-z0-9_.-]*)["']?[\t\x20]*[:=][^\r\n]*
 |^[\t\x20+\-]*(?:export[\t\x20]+)?(?-i:[A-Z_][A-Z0-9_]*)[\t\x20]*=[^\r\n]+
 "#,
    )
});
static ANSI: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]"));
/// Mask credential patterns, configuration assignments and complete or partial PEM blocks.
pub fn redact(input: &str) -> String {
    let (Ok(pattern), Ok(ansi)) = (&*SECRET, &*ANSI) else {
        return MASK.into();
    };
    let clean = ansi.replace_all(input, "");
    let mut in_block = false;
    let mut text = String::new();
    for line in clean.split_inclusive('\n') {
        if line.contains("-----BEGIN ") {
            in_block = true;
            text.push_str(MASK);
            if line.ends_with('\n') {
                text.push('\n')
            }
        }
        if in_block {
            if line.contains("-----END ") {
                in_block = false
            }
        } else {
            text.push_str(line)
        }
    }
    pattern.replace_all(&text, MASK).into_owned()
}
/// Supply extra context for an untrusted command. Unknown syntax always needs review.
pub(crate) fn risk(cmd: &str) -> &'static str {
    let lower = cmd.to_ascii_lowercase();
    if lower.contains("sudo") {
        return "privilege escalation";
    }
    if ["curl", "wget", "ssh ", "scp "]
        .iter()
        .any(|s| lower.contains(s))
    {
        return "network access and possible data disclosure";
    }
    if lower.contains("rm ") {
        return "possible permanent deletion";
    }
    if lower.contains('>') || lower.contains("../") {
        return "possible write outside the workspace";
    }
    "unrestricted shell can delete files, use privileges, access the network or leave this workspace"
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn secrets() {
        let data=format!("export A=hidden\nfoo sk-{} ghp_{} AKIA{}\n\"api_key\": \"hidden\"\n-----BEGIN {}-----\nhidden\n-----END {}-----\nok\n-----BEGIN CERTIFICATE-----\nhidden","hidden","hidden","HIDDENHIDDENHIDDEN","PRIVATE KEY","PRIVATE KEY");
        let safe = redact(&data);
        assert!(!safe.to_lowercase().contains("hidden") && safe.contains("ok\n"));
        assert!(!redact("sk-\x1b[31mabcdef").contains("abcdef"));
    }
    #[test]
    fn dangerous_commands() {
        use crate::*;
        for cmd in [
            "rm -rf src/",
            "sudo true",
            "curl example.org",
            "wget example.org",
            "echo a > ../b",
            "pwd; env",
            "sh -c true",
        ] {
            let action = Action::RunShell {
                command: cmd.into(),
            };
            let check = |mode| {
                SafetyPolicy {
                    root: std::path::Path::new("/"),
                    mode,
                    cow: true,
                }
                .check(&action)
            };
            assert!(matches!(check(SafetyMode::Guarded), Decision::Confirm(_)));
            assert!(matches!(check(SafetyMode::Autonomous), Decision::Deny(_)));
        }
    }
}
