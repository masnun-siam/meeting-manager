//! Which tool or server writes the summary (`[summary]` in `config.toml`), and the rules for
//! choosing one. Running it is `summarise`'s job.

use std::ffi::{OsStr, OsString};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use ureq::http::Uri;

use crate::config::Config;
use crate::install::find_on_path;

#[derive(ValueEnum, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    /// Claude Code, through `claude_path`.
    #[default]
    Claude,
    /// Any server with an OpenAI-compatible `/chat/completions`.
    Openai,
    /// Qwen Code.
    Qwen,
    /// OpenCode.
    Opencode,
    /// Hermes Agent.
    Hermes,
}

impl Provider {
    /// The name in `config.toml` and on the command line; for the CLIs also the program's.
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Openai => "openai",
            Self::Qwen => "qwen",
            Self::Opencode => "opencode",
            Self::Hermes => "hermes",
        }
    }

    /// The name in messages.
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Openai => "The summary server",
            Self::Qwen => "Qwen Code",
            Self::Opencode => "OpenCode",
            Self::Hermes => "Hermes",
        }
    }
}

/// `[summary]`. Holds no secret: the API key is in the Keychain.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SummaryConfig {
    #[serde(default)]
    pub provider: Provider,
    /// Absent: `opus` for Claude, the CLI's own default for the others. `openai` needs one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Absolute path of the Qwen Code, OpenCode or Hermes CLI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<PathBuf>,
    /// The `openai` server, up to and without `/chat/completions`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
}

impl SummaryConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The CLI's path, or an error naming the fix.
    pub fn command(&self) -> anyhow::Result<&Path> {
        self.command
            .as_deref()
            .filter(|p| p.is_absolute())
            .with_context(|| {
                format!(
                    "no absolute `command` for {name}; run `meeting config set-provider {name}`",
                    name = self.provider.name()
                )
            })
    }

    /// The checked server address and model, or an error naming the fix.
    pub fn server(&self) -> anyhow::Result<(BaseUrl, &str)> {
        const FIX: &str =
            "run `meeting config set-provider openai --base-url <address> --model <model>`";
        let url = self
            .base_url
            .as_deref()
            .with_context(|| format!("no summary server address; {FIX}"))?;
        let model = self
            .model
            .as_deref()
            .with_context(|| format!("no summary model; {FIX}"))?;
        Ok((BaseUrl::parse(url)?, model))
    }
}

/// An address the transcript and the API key may be sent to: https anywhere, plain http only
/// on this machine or the private network.
#[derive(Clone, Debug, PartialEq)]
pub struct BaseUrl {
    text: String,
    origin: String,
}

impl BaseUrl {
    pub fn parse(address: &str) -> anyhow::Result<BaseUrl> {
        const EXPECTED: &str = "expected an address such as https://api.openai.com/v1";
        let address = address.trim().trim_end_matches('/');
        // `Uri` drops a fragment silently, so it is refused before parsing.
        if address.contains('#') {
            bail!("the summary server address has a #fragment; {EXPECTED}");
        }
        let uri: Uri = address
            .parse()
            .ok()
            .with_context(|| format!("the summary server address is not valid; {EXPECTED}"))?;
        let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) else {
            bail!("the summary server address is not complete; {EXPECTED}");
        };
        // The address is stored in the config and shown, so it must not carry a secret.
        if authority.as_str().contains('@') || uri.query().is_some() {
            bail!(
                "the summary server address holds a user name or a query; {EXPECTED}, and store a key with `meeting config set-summary-key`"
            );
        }
        let host = authority.host().to_ascii_lowercase();
        match scheme {
            "https" => {}
            "http" if is_local(&host) => {}
            "http" => bail!(
                "plain http is only allowed on this machine or a private network address; use https for {host}"
            ),
            _ => bail!("the summary server address is not http or https; {EXPECTED}"),
        }
        let port = match (authority.port_u16(), scheme) {
            (Some(port), _) => port,
            (None, "https") => 443,
            (None, _) => 80,
        };
        Ok(BaseUrl {
            text: address.to_string(),
            origin: format!("{scheme}://{host}:{port}"),
        })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// `scheme://host:port`. The API key is stored under it, so a key is never sent to
    /// another server than the one it was entered for.
    pub fn origin(&self) -> &str {
        &self.origin
    }
}

/// Loopback, a private or link-local IP address, `localhost` or an mDNS `.local` name. Any
/// other name could resolve to a public address, so it needs https.
fn is_local(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(IpAddr::V6(ip)) => {
            ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
        }
        Err(_) => host == "localhost" || host.ends_with(".local"),
    }
}

/// Where the CLIs are usually installed. The desktop app and Chrome start the tool with a
/// bare `PATH`.
fn usual_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = [
        ".local/bin",
        ".opencode/bin",
        ".npm-global/bin",
        ".bun/bin",
        ".volta/bin",
    ]
    .iter()
    .map(|d| home.join(d))
    .collect();
    dirs.extend(["/opt/homebrew/bin".into(), "/usr/local/bin".into()]);
    dirs
}

fn find_command(name: &str, path_var: &OsStr, home: &Path) -> Option<PathBuf> {
    find_on_path(name, path_var)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            let dirs = std::env::join_paths(usual_dirs(home)).ok()?;
            find_on_path(name, &dirs)
        })
}

/// The `PATH` a summary CLI runs with. Qwen Code is a `#!/usr/bin/env node` script, so `node`
/// must be found; the caller's `PATH` is left out so `meeting doctor` in a terminal sees what
/// a run started by Chrome sees.
pub fn command_path(command: &Path, home: &Path) -> OsString {
    let mut dirs: Vec<PathBuf> = command
        .parent()
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    dirs.extend(usual_dirs(home));
    dirs.extend(["/usr/bin".into(), "/bin".into()]);
    dirs.retain(|d| !d.as_os_str().as_encoded_bytes().contains(&b':'));
    std::env::join_paths(dirs).unwrap_or_default()
}

/// True when `<command> --version` exits 0 within `timeout`.
pub fn command_runs(command: &Path, home: &Path, timeout: Duration) -> bool {
    let Ok(mut child) = Command::new(command)
        .arg("--version")
        .env("PATH", command_path(command, home))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// How long `<command> --version` may take.
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(8);

/// `meeting config set-provider`: the checked `[summary]` to save.
pub fn choose(
    provider: Provider,
    model: Option<String>,
    base_url: Option<String>,
    command: Option<PathBuf>,
    path_var: &OsStr,
    home: &Path,
) -> anyhow::Result<SummaryConfig> {
    let model = model
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());
    // A model is passed as an argument, so it must not read as a flag.
    if model.as_deref().is_some_and(|m| m.starts_with('-')) {
        bail!("a model name cannot start with -");
    }
    if base_url.is_some() && provider != Provider::Openai {
        bail!("--base-url is only for the openai provider");
    }
    let cli = !matches!(provider, Provider::Claude | Provider::Openai);
    if command.is_some() && !cli {
        bail!("--command is only for the qwen, opencode and hermes providers");
    }
    let mut chosen = SummaryConfig {
        provider,
        model,
        command: None,
        base_url: None,
    };
    if provider == Provider::Openai {
        chosen.base_url = base_url;
        let url = chosen.server()?.0;
        chosen.base_url = Some(url.as_str().to_string());
    }
    if cli {
        let name = provider.name();
        let path = match command {
            Some(path) if !path.is_absolute() => bail!("--command must be an absolute path"),
            Some(path) => path,
            None => find_command(name, path_var, home).with_context(|| {
                format!("{name} not found; install it, or pass its absolute path with --command")
            })?,
        };
        if !command_runs(&path, home, VERSION_TIMEOUT) {
            bail!(
                "`{} --version` failed; check the {} installation",
                path.display(),
                provider.label()
            );
        }
        chosen.command = Some(path);
    }
    Ok(chosen)
}

/// Saves the checked choice in the config at `path`, keeping everything else in it.
pub fn set_provider(
    path: &Path,
    chosen: SummaryConfig,
    path_var: &OsStr,
    home: &Path,
) -> anyhow::Result<()> {
    let mut config = Config::load_from(path)?;
    // `install` leaves the path empty when it finds no `claude`.
    if chosen.provider == Provider::Claude && !config.claude_path.is_file() {
        config.claude_path = find_command("claude", path_var, home)
            .context("claude not found; install Claude Code")?;
    }
    config.summary = chosen;
    config.save_to(path)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::test_support::temp;

    fn script(path: &Path, body: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn pick(
        provider: Provider,
        model: Option<&str>,
        url: Option<&str>,
        command: Option<PathBuf>,
        home: &Path,
    ) -> Result<SummaryConfig, String> {
        choose(
            provider,
            model.map(Into::into),
            url.map(Into::into),
            command,
            OsStr::new(""),
            home,
        )
        .map_err(|e| format!("{e:#}"))
    }

    #[test]
    fn https_is_allowed_anywhere_and_http_only_near() {
        for ok in [
            "https://api.openai.com/v1",
            "https://example.com",
            "http://localhost:11434/v1",
            "http://127.0.0.1:8080/v1",
            "http://[::1]:8080/v1",
            "http://192.168.1.20:8000/v1",
            "http://10.0.0.5/v1",
            "http://172.16.0.1/v1",
            "http://[fd00::1]/v1",
            "http://box.local:1234/v1",
        ] {
            assert_eq!(BaseUrl::parse(ok).unwrap().as_str(), ok);
        }
        for bad in [
            "http://api.openai.com/v1",
            "http://8.8.8.8/v1",
            "http://172.32.0.1/v1",
            "http://localhost.evil.com/v1",
            "http://127.0.0.1.evil.com/v1",
            "http://evil.com/.local",
            "http://box/v1",
            "ftp://localhost/v1",
            "localhost:11434/v1",
            "api.openai.com/v1",
            "https://user:pw@example.com/v1",
            "http://localhost@evil.com/v1",
            "https://example.com/v1?key=abc",
            "https://example.com/v1#x",
            "",
        ] {
            assert!(BaseUrl::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_refused_address_is_not_repeated_with_its_secret() {
        let e = BaseUrl::parse("https://user:SECRET@example.com/v1?k=SECRET").unwrap_err();
        assert!(!format!("{e:#}").contains("SECRET"));
    }

    #[test]
    fn the_origin_fills_in_the_port_and_ignores_case_and_path() {
        let origin = |u: &str| BaseUrl::parse(u).unwrap().origin().to_string();
        assert_eq!(
            origin("https://API.example.com/v1/"),
            "https://api.example.com:443"
        );
        assert_eq!(
            origin("https://api.example.com:443"),
            "https://api.example.com:443"
        );
        assert_eq!(origin("http://localhost/v1"), "http://localhost:80");
        assert_ne!(origin("https://a.com"), origin("https://a.com:8443"));
    }

    #[test]
    fn openai_needs_an_address_and_a_model() {
        let home = temp("choose-openai");
        let ok = pick(
            Provider::Openai,
            Some(" m "),
            Some("http://localhost:1/v1/"),
            None,
            &home,
        )
        .unwrap();
        assert_eq!(ok.base_url.as_deref(), Some("http://localhost:1/v1"));
        assert_eq!(ok.model.as_deref(), Some("m"));
        let e = pick(Provider::Openai, Some("m"), None, None, &home).unwrap_err();
        assert!(
            e.starts_with("no summary server address; run `meeting config"),
            "{e}"
        );
        let e = pick(
            Provider::Openai,
            Some(" "),
            Some("https://a.com"),
            None,
            &home,
        )
        .unwrap_err();
        assert!(
            e.starts_with("no summary model; run `meeting config"),
            "{e}"
        );
    }

    #[test]
    fn options_of_another_provider_and_flag_like_models_are_refused() {
        let home = temp("choose-refused");
        let url = Some("https://a.com");
        assert!(pick(Provider::Claude, None, url, None, &home).is_err());
        assert!(pick(Provider::Qwen, None, url, None, &home).is_err());
        assert!(pick(Provider::Claude, None, None, Some("/c".into()), &home).is_err());
        assert!(pick(Provider::Openai, Some("m"), url, Some("/c".into()), &home).is_err());
        assert!(pick(Provider::Claude, Some("--tools"), None, None, &home).is_err());
        assert!(pick(Provider::Hermes, None, None, Some("hermes".into()), &home).is_err());
    }

    #[test]
    fn a_cli_is_found_in_the_usual_places_and_must_run() {
        let home = temp("choose-cli");
        // A name no machine has, so an installed CLI cannot change the result.
        assert_eq!(
            find_command("meeting-no-such-cli", OsStr::new(""), &home),
            None
        );
        let path = home.join(".opencode/bin/opencode");
        script(&path, "exit 0");
        let chosen = pick(Provider::Opencode, None, None, None, &home).unwrap();
        assert_eq!(chosen.command.as_deref(), Some(path.as_path()));
        script(&path, "exit 3");
        let e = pick(Provider::Opencode, None, None, Some(path), &home).unwrap_err();
        assert!(e.contains("--version` failed"), "{e}");
    }

    #[test]
    fn saving_a_provider_keeps_the_rest_and_finds_a_missing_claude() {
        let home = temp("set-provider");
        let path = home.join("config.toml");
        let text = "recordings_dir = \"/r\"\nvault_dir = \"/v\"\nvault_folder = \"Calls\"\nffmpeg_path = \"/f\"\nclaude_path = \"\"\nextension_id = \"x\"\nmeeting_path = \"/m\"\n";
        fs::write(&path, text).unwrap();
        let server = SummaryConfig {
            provider: Provider::Openai,
            model: Some("m".into()),
            command: None,
            base_url: Some("https://a.com/v1".into()),
        };
        set_provider(&path, server.clone(), OsStr::new(""), &home).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            format!(
                "{text}\n[summary]\nprovider = \"openai\"\nmodel = \"m\"\nbase_url = \"https://a.com/v1\"\n"
            )
        );
        assert_eq!(Config::load_from(&path).unwrap().summary, server);

        script(&home.join("bin/claude"), "exit 0");
        let path_var = home.join("bin");
        set_provider(&path, SummaryConfig::default(), path_var.as_os_str(), &home).unwrap();
        let config = Config::load_from(&path).unwrap();
        assert_eq!(config.claude_path, home.join("bin/claude"));
        assert!(!fs::read_to_string(&path).unwrap().contains("[summary]"));
    }

    #[test]
    fn a_cli_that_hangs_does_not_count_as_running() {
        let home = temp("hang");
        let path = home.join("cli");
        script(&path, "exec sleep 30");
        let started = Instant::now();
        assert!(!command_runs(&path, &home, Duration::from_millis(200)));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_script_finds_its_interpreter_beside_itself() {
        let home = temp("interpreter");
        script(&home.join("bin/fake-node"), "exit 0");
        let cli = home.join("bin/cli");
        fs::write(&cli, "#!/usr/bin/env fake-node\n").unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(command_runs(&cli, &home, Duration::from_secs(5)));
    }
}
