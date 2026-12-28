//! Which tool writes the summary (`[summary]` in `config.toml`): read from the config, changed
//! by running the `meeting` tool as a subprocess. The app never touches the Keychain and never
//! writes `config.toml` — the tool does, so the rules stay in one place.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use meeting::provider::Provider;
use serde_json::{Value, json};

use crate::env::Env;
use crate::notes::meeting_path;
use crate::reply;

use super::{Admin, INSTALL};

/// `summary_settings`: the configured provider, model and server address, or `not_configured`.
pub fn settings(env: &Env) -> Value {
    let config = match env.config() {
        Ok(config) => config,
        Err(message) => return reply::err("not_configured", message),
    };
    let summary = &config.summary;
    reply::ok(json!({
        "provider": summary.provider.name(),
        "model": summary.model,
        "base_url": summary.base_url,
    }))
}

/// `set_summary_settings`: change the provider through the tool. The model and address go as
/// `--flag=value` arguments so a value can never be read as a flag; the key goes to the tool's
/// stdin only, never as an argument or in a reply.
pub fn set(
    env: &Env,
    admin: &Admin,
    provider: String,
    model: String,
    base_url: String,
    api_key: String,
) -> Value {
    let provider = match serde_json::from_value::<Provider>(Value::String(provider)) {
        Ok(provider) => provider,
        Err(_) => return reply::err("refused", "unknown summary provider"),
    };
    let exe = match meeting_path(env) {
        Ok(exe) => exe,
        Err(_) => return reply::err("not_configured", INSTALL),
    };
    let mut args = vec![
        "config".to_string(),
        "set-provider".to_string(),
        provider.name().to_string(),
    ];
    let model = model.trim();
    if !model.is_empty() {
        args.push(format!("--model={model}"));
    }
    let base_url = base_url.trim();
    if provider == Provider::Openai && !base_url.is_empty() {
        args.push(format!("--base-url={base_url}"));
    }
    tracing::info!(provider = provider.name(), "setting the summary provider");
    if let Err(reason) = (admin.tool)(&exe, &args, "", admin.tool_timeout) {
        tracing::warn!(
            provider = provider.name(),
            "the summary provider was refused"
        );
        return reply::err("refused", reason);
    }
    // Only the openai provider has a Keychain item, and only a non-blank key creates one.
    let api_key = api_key.trim();
    if provider == Provider::Openai && !api_key.is_empty() {
        if let Err(reason) = (admin.tool)(
            &exe,
            &["config".to_string(), "set-summary-key".to_string()],
            &format!("{api_key}\n"),
            admin.tool_timeout,
        ) {
            tracing::warn!(provider = provider.name(), "the summary key was not saved");
            return reply::err(
                "key_failed",
                format!("The provider was saved, but the key was not: {reason}"),
            );
        }
    }
    // The tool wrote `config.toml`; answer with what it now holds.
    settings(env)
}

/// `<exe> <args...>`: argument list, no shell; stdin piped, written and closed (a broken pipe
/// is not an error); stdout null; stderr piped and read in a thread, so a full pipe cannot
/// block. Killed after `timeout`. `Err` is a reason safe to log and show.
pub fn run_tool(exe: &Path, args: &[String], stdin: &str, timeout: Duration) -> Result<(), String> {
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "cannot start the meeting tool")?;
    {
        let mut pipe = child.stdin.take().ok_or("no stdin")?;
        // A tool that exits without reading leaves a broken pipe; that is not an error here.
        let _ = pipe.write_all(stdin.as_bytes());
    }
    let mut stderr = child.stderr.take().ok_or("no stderr")?;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut out = Vec::new();
        let read = stderr.read_to_end(&mut out).map(|_| out);
        let _ = sender.send(read);
    });
    let deadline = Instant::now() + timeout;
    let read = receiver.recv_timeout(timeout);
    // A tool that closed stderr but keeps running is still bound by the deadline.
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    if !matches!(child.try_wait(), Ok(Some(_))) {
        let _ = child.kill();
        let _ = child.wait();
        return Err("the meeting tool timed out".into());
    }
    let status = child.wait().map_err(|_| "cannot start the meeting tool")?;
    let stderr_text = match read {
        Ok(Ok(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
        _ => String::new(),
    };
    if status.success() {
        return Ok(());
    }
    Err(reason_from_stderr(&stderr_text))
}

/// The tool's own reason for a non-zero exit: the text after the last `Error: ` on the first
/// line that carries one (`set-summary-key` prints its prompt on that same line), trimmed and
/// capped. Without such a line there is nothing to show but the fix.
fn reason_from_stderr(stderr: &str) -> String {
    const FALLBACK: &str = "the meeting tool failed; run `meeting install`";
    const MARKER: &str = "Error: ";
    let Some(line) = stderr.lines().find(|line| line.contains(MARKER)) else {
        return FALLBACK.into();
    };
    let Some(at) = line.rfind(MARKER) else {
        return FALLBACK.into();
    };
    let reason = line[at + MARKER.len()..].trim();
    if reason.is_empty() {
        return FALLBACK.into();
    }
    reason.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use meeting::config::Config;
    use meeting::provider::SummaryConfig;

    use super::*;

    /// A temp home with a config, a recordings folder and a vault; removed on drop.
    struct Fixture {
        env: Env,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.env.home);
        }
    }

    impl Fixture {
        fn new(name: &str) -> Fixture {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let home = std::env::temp_dir().join(format!(
                "meeting-desktop-summary-{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(home.join("Recordings")).unwrap();
            fs::create_dir_all(home.join("Vault/Meetings")).unwrap();
            let home = fs::canonicalize(home).unwrap();
            let fixture = Fixture { env: Env::at(home) };
            fixture.write_config(None, SummaryConfig::default());
            fixture
        }

        fn write_config(&self, meeting_path: Option<PathBuf>, summary: SummaryConfig) {
            let home = &self.env.home;
            let config = Config {
                recordings_dir: home.join("Recordings"),
                vault_dir: home.join("Vault"),
                vault_folder: "Meetings".into(),
                ffmpeg_path: "/opt/homebrew/bin/ffmpeg".into(),
                claude_path: "/usr/local/bin/claude".into(),
                extension_id: "abcdefghijklmnopabcdefghijklmnop".into(),
                meeting_path,
                summary,
            };
            config
                .save_to(&home.join(".config/meeting-manager/config.toml"))
                .unwrap();
        }

        fn remove_config(&self) {
            fs::remove_file(self.env.home.join(".config/meeting-manager/config.toml")).unwrap();
        }

        /// An executable `meeting` stand-in running `script`, named in the config.
        fn install_tool(&self, script: &str) -> PathBuf {
            let tool = self.env.home.join("bin/meeting");
            fs::create_dir_all(tool.parent().unwrap()).unwrap();
            fs::write(&tool, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
            self.write_config(Some(tool.clone()), SummaryConfig::default());
            tool
        }

        /// A stub that records its arguments (one per line) and its stdin to files beside
        /// itself, rewrites the `[summary]` table for `set-provider`, then runs `body`.
        fn install_recorder(&self, body: &str) -> PathBuf {
            let script = format!(
                "dir=$(dirname \"$0\")\n\
                 printf '%s\\n' \"$@\" >> \"$dir/args.txt\"\n\
                 cat >> \"$dir/stdin.txt\"\n\
                 config=\"$dir/../.config/meeting-manager/config.toml\"\n\
                 if [ \"$2\" = set-provider ]; then\n\
                 if grep -q '^\\[summary\\]' \"$config\" 2>/dev/null; then\n\
                 sed '/^\\[summary\\]/,$d' \"$config\" > \"$config.tmp\" && mv \"$config.tmp\" \"$config\"\n\
                 fi\n\
                 provider=\"$3\"\n\
                 model=\"\"\n\
                 base_url=\"\"\n\
                 for arg in \"$@\"; do\n\
                 case \"$arg\" in\n\
                 --model=*) model=\"${{arg#--model=}}\" ;;\n\
                 --base-url=*) base_url=\"${{arg#--base-url=}}\" ;;\n\
                 esac\n\
                 done\n\
                 echo '[summary]' >> \"$config\"\n\
                 echo \"provider = \\\"$provider\\\"\" >> \"$config\"\n\
                 [ -n \"$model\" ] && echo \"model = \\\"$model\\\"\" >> \"$config\"\n\
                 [ -n \"$base_url\" ] && echo \"base_url = \\\"$base_url\\\"\" >> \"$config\"\n\
                 fi\n\
                 :\n\
                 {body}\n"
            );
            self.install_tool(&script)
        }

        fn args(&self) -> Vec<String> {
            match fs::read_to_string(self.env.home.join("bin/args.txt")) {
                Ok(text) => text.lines().map(str::to_string).collect(),
                Err(_) => vec![],
            }
        }

        fn stdin(&self) -> String {
            fs::read_to_string(self.env.home.join("bin/stdin.txt")).unwrap_or_default()
        }
    }

    fn admin() -> Admin {
        Admin {
            progress: Default::default(),
            trash: unused_trash,
            doctor: unused_doctor,
            doctor_timeout: Duration::from_secs(10),
            tool: run_tool,
            tool_timeout: Duration::from_secs(15),
        }
    }

    fn unused_trash(_: &Path) -> std::io::Result<()> {
        Ok(())
    }

    fn unused_doctor(_: &Path, _: Duration) -> Result<String, &'static str> {
        Ok(String::new())
    }

    fn code(reply: &Value) -> &str {
        assert_eq!(reply["ok"], false, "{reply}");
        reply["code"].as_str().unwrap()
    }

    /// Compares recorded arguments (a `Vec<String>`) with expected literals, one per line.
    fn assert_args(actual: &[String], expected: &[&str]) {
        assert_eq!(actual.len(), expected.len(), "{actual:?}");
        for (a, e) in actual.iter().zip(expected.iter()) {
            assert_eq!(a.as_str(), *e);
        }
    }

    fn set_provider(f: &Fixture, provider: &str, model: &str, base_url: &str, key: &str) -> Value {
        set(
            &f.env,
            &admin(),
            provider.into(),
            model.into(),
            base_url.into(),
            key.into(),
        )
    }

    #[test]
    fn settings_reports_the_default_and_a_configured_summary() {
        let f = Fixture::new("settings");
        assert_eq!(
            settings(&f.env),
            json!({"ok": true, "provider": "claude", "model": null, "base_url": null})
        );
        let server = SummaryConfig {
            provider: Provider::Openai,
            model: Some("gpt-4o".into()),
            command: None,
            base_url: Some("https://api.example.com/v1".into()),
        };
        f.write_config(None, server);
        assert_eq!(
            settings(&f.env),
            json!({"ok": true, "provider": "openai", "model": "gpt-4o",
                "base_url": "https://api.example.com/v1"})
        );
    }

    #[test]
    fn settings_without_a_config_is_not_configured() {
        let f = Fixture::new("settings-none");
        f.remove_config();
        let reply = settings(&f.env);
        assert_eq!(code(&reply), "not_configured");
        assert!(
            reply["message"]
                .as_str()
                .unwrap()
                .contains("meeting install")
        );
    }

    #[test]
    fn an_unknown_provider_runs_nothing() {
        let f = Fixture::new("unknown");
        f.install_recorder("");
        let reply = set_provider(&f, "bogus", "", "", "");
        assert_eq!(code(&reply), "refused");
        assert_eq!(reply["message"], "unknown summary provider");
        assert!(!f.env.home.join("bin/args.txt").exists());
    }

    #[test]
    fn the_arguments_are_one_flag_equals_value_each() {
        let f = Fixture::new("args");
        f.install_recorder("");
        // claude with a blank model: no --model, and never a --base-url.
        let reply = set_provider(&f, "claude", "  ", "https://a.com", "");
        assert_eq!(reply["ok"], true, "{reply}");
        assert_args(&f.args(), &["config", "set-provider", "claude"]);
        assert_eq!(f.stdin(), "");

        // qwen with a model.
        let reply = set_provider(&f, "qwen", "qwen-max", "", "");
        assert_eq!(reply["ok"], true, "{reply}");
        assert_args(
            &f.args(),
            &[
                "config",
                "set-provider",
                "claude",
                "config",
                "set-provider",
                "qwen",
                "--model=qwen-max",
            ],
        );

        // openai with both.
        let reply = set_provider(&f, "openai", "gpt-4o", "https://a.com/v1", "");
        assert_eq!(reply["ok"], true, "{reply}");
        let args = f.args();
        assert_args(
            &args[7..],
            &[
                "config",
                "set-provider",
                "openai",
                "--model=gpt-4o",
                "--base-url=https://a.com/v1",
            ],
        );

        // A model that looks like a flag is still one `--model=` argument.
        let reply = set_provider(&f, "claude", "--tools", "", "");
        assert_eq!(reply["ok"], true, "{reply}");
        assert!(f.args().contains(&"--model=--tools".to_string()));
    }

    #[test]
    fn the_base_url_is_only_sent_for_openai() {
        let f = Fixture::new("base-url");
        f.install_recorder("");
        let reply = set_provider(&f, "claude", "", "https://a.com", "");
        assert_eq!(reply["ok"], true, "{reply}");
        assert!(!f.args().iter().any(|a| a.starts_with("--base-url")));

        let reply = set_provider(&f, "openai", "m", "https://a.com", "");
        assert_eq!(reply["ok"], true, "{reply}");
        assert!(f.args().contains(&"--base-url=https://a.com".to_string()));
    }

    #[test]
    fn the_key_goes_to_stdin_and_never_into_an_argument_or_reply() {
        let f = Fixture::new("key");
        f.install_recorder("");
        let reply = set_provider(&f, "openai", "m", "https://a.com", "sk-secret");
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(f.stdin(), "sk-secret\n");
        assert!(!f.args().iter().any(|a| a.contains("sk-secret")));
        assert!(!reply.to_string().contains("sk-secret"));
    }

    #[test]
    fn a_blank_key_runs_only_the_provider_command() {
        let f = Fixture::new("blank-key");
        f.install_recorder("");
        let reply = set_provider(&f, "openai", "m", "https://a.com", "   ");
        assert_eq!(reply["ok"], true, "{reply}");
        // The only invocation is `set-provider`; a `set-summary-key` run would be the last one.
        assert_args(
            &f.args(),
            &[
                "config",
                "set-provider",
                "openai",
                "--model=m",
                "--base-url=https://a.com",
            ],
        );
    }

    #[test]
    fn a_successful_set_answers_with_the_config_read_again() {
        let f = Fixture::new("reply");
        f.install_recorder("");
        let reply = set_provider(&f, "openai", "gpt-4o", "https://a.com/v1", "");
        assert_eq!(
            reply,
            json!({"ok": true, "provider": "openai", "model": "gpt-4o",
                "base_url": "https://a.com/v1"})
        );
    }

    #[test]
    fn a_refusal_takes_its_reason_from_the_tools_stderr() {
        let f = Fixture::new("refused");
        f.install_recorder("echo 'Error: a model name cannot start with -' >&2\nexit 1");
        let reply = set_provider(&f, "claude", "x", "", "");
        assert_eq!(code(&reply), "refused");
        assert_eq!(reply["message"], "a model name cannot start with -");
    }

    #[test]
    fn a_key_that_fails_says_the_provider_was_saved_but_the_key_was_not() {
        let f = Fixture::new("key-failed");
        f.install_recorder(
            "if [ \"$2\" = set-summary-key ]; then\n\
             echo 'Summary API key: Error: cannot write the Keychain' >&2\n\
             exit 1\n\
             fi",
        );
        let reply = set_provider(&f, "openai", "m", "https://a.com", "sk-secret");
        assert_eq!(code(&reply), "key_failed");
        assert_eq!(
            reply["message"],
            "The provider was saved, but the key was not: cannot write the Keychain"
        );
        assert!(!reply.to_string().contains("sk-secret"));
    }

    #[test]
    fn a_reason_needs_an_error_line_and_is_capped() {
        assert_eq!(
            reason_from_stderr("nothing useful\nanother line\n"),
            "the meeting tool failed; run `meeting install`"
        );
        // The prompt of `set-summary-key` shares the line with the error.
        assert_eq!(
            reason_from_stderr("Summary API key: Error: bad key\n"),
            "bad key"
        );
        // The last `Error: ` on the first matching line wins.
        assert_eq!(
            reason_from_stderr("first Error: noise, then Error: the real reason\n"),
            "the real reason"
        );
        let long = "x".repeat(400);
        assert_eq!(
            reason_from_stderr(&format!("Error: {long}\n"))
                .chars()
                .count(),
            300
        );
    }

    #[test]
    fn a_missing_tool_is_not_configured() {
        let f = Fixture::new("no-tool");
        // No `meeting_path` in the config at all.
        let reply = set_provider(&f, "claude", "", "", "");
        assert_eq!(code(&reply), "not_configured");
        assert_eq!(reply["message"], INSTALL);
    }

    #[test]
    fn run_tool_reports_a_tool_that_cannot_start_or_times_out() {
        let f = Fixture::new("run-tool");
        let args = vec![
            "config".to_string(),
            "set-provider".to_string(),
            "claude".to_string(),
        ];
        assert_eq!(
            run_tool(
                Path::new("/no/such/meeting"),
                &args,
                "",
                Duration::from_secs(1)
            ),
            Err("cannot start the meeting tool".into())
        );

        // Keeps running with stderr open: killed at the deadline.
        let tool = f.install_tool("sleep 5");
        let started = Instant::now();
        assert_eq!(
            run_tool(&tool, &args, "", Duration::from_millis(200)),
            Err("the meeting tool timed out".into())
        );
        assert!(started.elapsed() < Duration::from_secs(3));

        // Closes stderr but keeps running: still killed at the deadline.
        let tool = f.install_tool("exec sleep 5 2>&-");
        let started = Instant::now();
        assert_eq!(
            run_tool(&tool, &args, "", Duration::from_millis(200)),
            Err("the meeting tool timed out".into())
        );
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn run_tool_writes_stdin_and_reads_a_non_zero_exit() {
        let f = Fixture::new("run-tool-ok");
        let args = vec!["config".to_string(), "set-summary-key".to_string()];
        let tool = f.install_tool("cat > \"$0.stdin\"\necho done");
        run_tool(&tool, &args, "sk-secret\n", Duration::from_secs(5)).unwrap();
        assert_eq!(
            fs::read_to_string(f.env.home.join("bin/meeting.stdin")).unwrap(),
            "sk-secret\n"
        );

        let tool = f.install_tool("echo 'Error: no' >&2\nexit 2");
        assert_eq!(
            run_tool(&tool, &args, "", Duration::from_secs(5)),
            Err("no".into())
        );
    }
}
