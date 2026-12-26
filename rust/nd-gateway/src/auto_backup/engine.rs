//! restic and rclone as child processes: argument lists (never a shell), a cleared environment (the app's own secrets do not reach them), the passphrase in
//! the environment and the credentials in the destination's 0600 config file, a lowered priority and a time limit. Whatever they print is redacted before it
//! is kept, shown or logged.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::settings::{self, Destination};
use crate::config::Config;

/// A long backup over a slow line may take this long; after it the process is stopped.
const LONG: Duration = Duration::from_secs(24 * 60 * 60);
const SHORT: Duration = Duration::from_secs(10 * 60);

/// `ND_RESTIC` / `ND_RCLONE`, else the program on PATH.
pub fn tool(name: &str) -> Option<PathBuf> {
    let var = format!("ND_{}", name.to_uppercase());
    if let Some(p) = std::env::var_os(&var).filter(|p| !p.is_empty()) {
        let p = PathBuf::from(p);
        return p.is_file().then_some(p);
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

#[derive(Debug)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

fn read_capped(mut from: impl Read) -> String {
    let mut all = Vec::new();
    let mut chunk = [0u8; 8192];
    while let Ok(n) = from.read(&mut chunk) {
        if n == 0 {
            break;
        }
        all.extend_from_slice(&chunk[..n]);
        // a long listing is kept whole (8 MB); beyond that only the end matters
        if all.len() > 8 << 20 {
            all.drain(..all.len() - (4 << 20));
        }
    }
    String::from_utf8_lossy(&all).into_owned()
}

/// Runs a prepared command: `input` on stdin, `on_line` for every line of stdout as it arrives.
fn run(mut cmd: Command, input: Option<&str>, limit: Duration, on_line: Option<Box<dyn FnMut(&str) + Send>>) -> Result<Output, String> {
    cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    // SAFETY: nice() is async-signal-safe and changes only the child
    unsafe {
        cmd.pre_exec(|| {
            libc::nice(10);
            Ok(())
        });
    }
    let program = cmd.get_program().to_string_lossy().to_string();
    let mut child = cmd.spawn().map_err(|e| format!("{program} could not be started: {e}"))?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        let _ = stdin.write_all(text.as_bytes());
    }
    let stdout = child.stdout.take().ok_or("no output pipe")?;
    let stderr = child.stderr.take().ok_or("no output pipe")?;
    let out = std::thread::spawn(move || match on_line {
        Some(mut f) => {
            let mut kept = String::new();
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                f(&line);
                // progress lines are many; the summary is what is read afterwards
                if !line.contains("\"message_type\":\"status\"") && kept.len() < 8 << 20 {
                    kept.push_str(&line);
                    kept.push('\n');
                }
            }
            kept
        }
        None => read_capped(stdout),
    });
    let err = std::thread::spawn(move || read_capped(stderr));
    let started = Instant::now();
    let mut pause = Duration::from_millis(5);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(200));
            }
            _ => {
                // the whole group: restic's rclone child too
                // SAFETY: kill() on the group this process made
                unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                let _ = child.wait();
                return Err(format!("{program} did not finish in {} seconds and was stopped", limit.as_secs()));
            }
        }
    };
    Ok(Output { code: status.code().unwrap_or(-1), stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

/// A command with a clean environment. Only what a network program needs is passed on: proxy, certificates, time zone.
fn command(cfg: &Config, program: &PathBuf) -> Result<Command, String> {
    let base = settings::base(cfg);
    for d in ["home", "tmp", "cache"] {
        settings::make_dir(&base.join(d)).map_err(|e| format!("The backup work folder could not be made: {e}"))?;
    }
    let mut c = Command::new(program);
    c.env_clear();
    for key in ["PATH", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "http_proxy", "https_proxy", "no_proxy", "SSL_CERT_FILE", "SSL_CERT_DIR", "TZ"] {
        if let Some(v) = std::env::var_os(key) {
            c.env(key, v);
        }
    }
    c.env("HOME", base.join("home")).env("TMPDIR", base.join("tmp")).env("GOMAXPROCS", "2").env("RCLONE_ASK_PASSWORD", "false")
        .env("RCLONE_CONTIMEOUT", "30s").env("RCLONE_LOW_LEVEL_RETRIES", "3").env("RESTIC_PROGRESS_FPS", "0.2");
    c.current_dir(base.join("tmp"));
    Ok(c)
}

/// The form rclone wants a password in. Given on stdin, so it is never an argument.
pub fn obscure(cfg: &Config, password: &str) -> Result<String, String> {
    let rclone = tool("rclone").ok_or("rclone is not installed on this server")?;
    let mut c = command(cfg, &rclone)?;
    c.args(["obscure", "-"]).env("RCLONE_CONFIG", "/dev/null");
    let out = run(c, Some(password), SHORT, None)?;
    let text = out.stdout.trim().to_string();
    if out.code != 0 || text.is_empty() {
        return Err("rclone could not prepare the password".into());
    }
    Ok(text)
}

/// The share names `section` (an rclone `smb` remote) can see. The settings file exists only while rclone runs.
pub fn smb_shares(cfg: &Config, section: &std::collections::BTreeMap<String, String>) -> Result<Vec<String>, String> {
    let rclone = tool("rclone").ok_or("rclone is not installed on this server")?;
    let mut c = command(cfg, &rclone)?;
    let conf = settings::base(cfg).join("tmp").join("shares.conf");
    let text = section.iter().fold(String::from("[nd]\n"), |acc, (k, v)| acc + format!("{k} = {v}\n").as_str());
    settings::write_private(&conf, text.as_bytes()).map_err(|e| format!("The search could not be prepared: {e}"))?;
    c.env("RCLONE_CONFIG", &conf).args(["lsjson", "nd:", "--dirs-only", "--retries", "1", "--low-level-retries", "1", "--contimeout", "10s", "--timeout", "20s"]);
    let out = run(c, None, Duration::from_secs(40), None);
    let _ = std::fs::remove_file(&conf);
    let out = out?;
    if out.code != 0 {
        // rclone's own words can repeat what it was given
        let secret = section.get("pass").cloned().unwrap_or_default();
        let said = out.stderr.replace(&secret, "***");
        let said: String = said.trim().chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
        return Err(format!("The shares could not be listed. Check the user and password: {said}"));
    }
    let rows: Vec<Value> = serde_json::from_str(out.stdout.trim()).map_err(|_| "rclone's list could not be read")?;
    Ok(rows.iter().filter_map(|r| r["Name"].as_str()).filter(|n| !n.ends_with('$')).map(super::discover::clean_name).filter(|n| !n.is_empty()).take(100).collect())
}

/// One destination, ready to be used.
pub struct Repo<'a> {
    cfg: &'a Config,
    restic: PathBuf,
    /// None for a local folder
    rclone: Option<PathBuf>,
    repository: String,
    conf: PathBuf,
    path: String,
    passphrase: Option<String>,
    secrets: Vec<String>,
}

/// The values in an rclone section that must never be shown: every value of a key that holds a secret, and the parts of a token.
fn secrets_of(conf: &str) -> Vec<String> {
    let mut out = vec![];
    for (k, v) in settings::conf_values(conf) {
        if matches!(k.as_str(), "type" | "vendor" | "scope" | "drive_type" | "host" | "port" | "user" | "url" | "hostname" | "domain" | "known_hosts_file" | "provider" | "region" | "endpoint") {
            continue;
        }
        if let Ok(Value::Object(token)) = serde_json::from_str::<Value>(&v) {
            out.extend(token.values().filter_map(|x| x.as_str().map(str::to_string)));
        }
        out.push(v);
    }
    out
}

impl<'a> Repo<'a> {
    pub fn open(cfg: &'a Config, dest: &Destination, passphrase: Option<String>) -> Result<Repo<'a>, String> {
        let restic = tool("restic").ok_or("restic is not installed on this server")?;
        let conf = settings::conf_path(cfg, &dest.id);
        let (rclone, repository, secrets) = if dest.kind == "local" {
            (None, dest.path.clone(), vec![])
        } else {
            let rclone = tool("rclone").ok_or("rclone is not installed on this server")?;
            let text = std::fs::read_to_string(&conf).map_err(|_| "The destination's settings are missing: save it again")?;
            (Some(rclone), format!("rclone:nd:{}", dest.path), secrets_of(&text))
        };
        let mut secrets = secrets;
        secrets.extend(passphrase.clone());
        Ok(Repo { cfg, restic, rclone, repository, conf, path: dest.path.clone(), passphrase, secrets })
    }

    /// A program's message, without anything secret and not endless.
    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_string();
        let mut secrets: Vec<&String> = self.secrets.iter().filter(|s| s.len() >= 4).collect();
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        for s in secrets {
            out = out.replace(s.as_str(), "***");
        }
        static URL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let url = URL.get_or_init(|| regex::Regex::new(r"(https?://)[^/\s:@]+:[^/\s@]+@").expect("pattern"));
        let out = url.replace_all(&out, "$1***@").into_owned();
        let out = out.trim();
        let from = out.char_indices().rev().nth(1500).map_or(0, |(i, _)| i);
        out[from..].to_string()
    }

    fn explain(&self, out: &Output) -> String {
        let why = match out.code {
            10 => "There is no backup repository at that place",
            11 => "The repository is locked by another program",
            12 => "Wrong passphrase for this repository",
            _ => "restic failed",
        };
        format!("{why}: {}", self.redact(&out.stderr))
    }

    fn command(&self, args: &[&str]) -> Result<Command, String> {
        let mut c = command(self.cfg, &self.restic)?;
        c.arg("-r").arg(&self.repository).arg("--cache-dir").arg(settings::base(self.cfg).join("cache"));
        match &self.passphrase {
            Some(p) => {
                c.env("RESTIC_PASSWORD", p);
            }
            None => {
                c.arg("--insecure-no-password");
            }
        }
        if let Some(rclone) = &self.rclone {
            c.arg("-o").arg(format!("rclone.program={}", rclone.display()));
            c.env("RCLONE_CONFIG", &self.conf);
        }
        c.args(args);
        Ok(c)
    }

    /// Any exit code.
    pub fn raw(&self, args: &[&str], long: bool, on_line: Option<Box<dyn FnMut(&str) + Send>>) -> Result<Output, String> {
        run(self.command(args)?, None, if long { LONG } else { SHORT }, on_line).map_err(|e| self.redact(&e))
    }

    /// Exit code 0, or an explanation.
    pub fn ok(&self, args: &[&str], long: bool) -> Result<String, String> {
        let out = self.raw(args, long, None)?;
        if out.code != 0 {
            return Err(self.explain(&out));
        }
        Ok(out.stdout)
    }

    pub fn failure(&self, out: &Output) -> String {
        self.explain(out)
    }

    /// Free space at the destination. None when it cannot be told (not every service says).
    pub fn free_space(&self) -> Option<u64> {
        let Some(rclone) = &self.rclone else { return crate::disk::free_bytes(crate::disk::existing_dir(std::path::Path::new(&self.path))) };
        let mut c = command(self.cfg, rclone).ok()?;
        c.env("RCLONE_CONFIG", &self.conf).args(["about", "--json", "--retries", "1", "--low-level-retries", "1", "--contimeout", "15s", "--timeout", "20s"]).arg(format!("nd:{}", self.path));
        let out = run(c, None, Duration::from_secs(30), None).ok().filter(|o| o.code == 0)?;
        serde_json::from_str::<Value>(out.stdout.trim()).ok()?["free"].as_u64()
    }

    /// Makes the folder if it can (which also proves the address and the sign-in) and says whether a repository is there.
    pub fn probe(&self) -> Result<bool, String> {
        match &self.rclone {
            Some(rclone) => {
                let mut c = command(self.cfg, rclone)?;
                c.env("RCLONE_CONFIG", &self.conf).args(["mkdir", "--retries", "1", "--low-level-retries", "1", "--contimeout", "15s", "--timeout", "60s"]).arg(format!("nd:{}", self.path));
                let out = run(c, None, Duration::from_secs(120), None).map_err(|e| self.redact(&e))?;
                if out.code != 0 {
                    return Err(format!("The destination could not be reached: {}", self.redact(&out.stderr)));
                }
            }
            None => {
                std::fs::create_dir_all(&self.path).map_err(|e| format!("The folder cannot be made or written: {e}"))?;
            }
        }
        let out = self.raw(&["cat", "config"], false, None)?;
        match out.code {
            0 => Ok(true),
            10 => Ok(false),
            _ => Err(self.explain(&out)),
        }
    }
}
