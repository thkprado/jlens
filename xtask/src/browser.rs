//! Headless browsers for the tests of the WebAssembly package: one of Chromium's family and
//! Firefox, which open a page of the local server's (`serve.rs`) and are ended once it has posted
//! its result.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use std::{env, fs, process, thread};

use anyhow::{Context, Result, bail};

use crate::serve::{News, Server};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Chrome, Chromium or Edge, whichever is found first.
    Chromium,
    Firefox,
}

/// The preferences of a new profile of Firefox's: no page of its own beside the one it is given, no
/// question about a script that takes long, and the page's console where its errors go.
const FIREFOX_PREFERENCES: &str = r#"
user_pref("browser.aboutwelcome.enabled", false);
user_pref("browser.preonboarding.enabled", false);
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("devtools.console.stdout.content", true);
user_pref("dom.max_script_run_time", 0);
"#;

/// How long a browser may take to open the page and hear from it.
const START: Duration = Duration::from_secs(60);

/// How long a page may take from one post to the next. The longest case takes 12 s on a desktop.
const SILENCE: Duration = Duration::from_secs(120);

pub struct Browser {
    kind: Kind,
    program: PathBuf,
}

impl Browser {
    /// The browser named by the environment, or the first one found where it is installed.
    pub fn find(kind: Kind) -> Option<Self> {
        let found = |program| Self { kind, program };
        if let Some(path) = env::var_os(kind.variable()) {
            return Some(found(PathBuf::from(path)));
        }
        let mut candidates: Vec<PathBuf> = Vec::new();
        if cfg!(windows) {
            for base in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
                if let Some(base) = env::var_os(base) {
                    let programs: &[&str] = match kind {
                        Kind::Chromium => &[
                            "Google/Chrome/Application/chrome.exe",
                            "Microsoft/Edge/Application/msedge.exe",
                        ],
                        Kind::Firefox => &["Mozilla Firefox/firefox.exe"],
                    };
                    candidates.extend(programs.iter().map(|p| Path::new(&base).join(p)));
                }
            }
        } else if cfg!(target_os = "macos") {
            let programs: &[&str] = match kind {
                Kind::Chromium => &[
                    "Google Chrome.app/Contents/MacOS/Google Chrome",
                    "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
                ],
                Kind::Firefox => &["Firefox.app/Contents/MacOS/firefox"],
            };
            candidates.extend(programs.iter().map(|p| Path::new("/Applications").join(p)));
        } else {
            let programs: &[&str] = match kind {
                Kind::Chromium => &[
                    "google-chrome",
                    "google-chrome-stable",
                    "chromium",
                    "chromium-browser",
                    "microsoft-edge",
                ],
                Kind::Firefox => &["firefox", "firefox-esr"],
            };
            let path = env::var_os("PATH").unwrap_or_default();
            let folders: Vec<PathBuf> = env::split_paths(&path).collect();
            for program in programs {
                candidates.extend(folders.iter().map(|dir| dir.join(program)));
            }
        }
        candidates.into_iter().find(|p| p.is_file()).map(found)
    }

    /// Opens `url`, whose page posts to `server`, and gives what the page told if it passed. A page
    /// that posts nothing at all is opened once more, as a browser now and then does not start.
    pub fn run(&self, server: &Server, url: &str) -> Result<String> {
        for attempt in 1..=2 {
            // What a page ended before still had to say.
            while server.news.try_recv().is_ok() {}
            let mut running = Running::start(self, url)?;
            let mut heard = Instant::now();
            let mut last: Option<String> = None;
            let why = loop {
                match server.news.recv_timeout(Duration::from_millis(100)) {
                    Ok(News::Progress(what)) => {
                        heard = Instant::now();
                        last = Some(what);
                    }
                    Ok(News::Ended { passed: true, log }) => return Ok(log),
                    Ok(News::Ended { passed: false, log }) => {
                        running.print_log();
                        let last = last.map_or(String::new(), |last| {
                            format!(", the last case begun: {last}")
                        });
                        bail!("{url} failed in {self}{last}:\n{log}");
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        let limit = if last.is_some() { SILENCE } else { START };
                        if let Some(status) = running.ended()? {
                            break format!("ended by itself ({status})");
                        }
                        if heard.elapsed() > limit {
                            break format!("told nothing for {} s", limit.as_secs());
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => bail!("the server ended"),
                }
            };
            running.print_log();
            if let Some(last) = last {
                bail!("{self} {why}, at {url}, in: {last}");
            }
            println!("{self} {why} before {url} loaded (attempt {attempt})");
        }
        bail!("{self} did not load {url}")
    }
}

impl std::fmt::Display for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.program.display().fmt(f)
    }
}

impl Kind {
    /// The environment variable that names the program.
    pub fn variable(self) -> &'static str {
        match self {
            Self::Chromium => "JLENS_BROWSER",
            Self::Firefox => "JLENS_FIREFOX",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Chromium => "Chrome, Chromium or Edge",
            Self::Firefox => "Firefox",
        }
    }
}

/// A browser at work in a new profile. Dropped, it ends with every process that it started, and
/// its profile is removed.
struct Running {
    child: Child,
    profile: PathBuf,
    /// The last lines that it wrote about errors and the page's console.
    log: Arc<Mutex<VecDeque<String>>>,
}

impl Running {
    fn start(browser: &Browser, url: &str) -> Result<Self> {
        let profile = env::temp_dir().join(format!(
            "jlens-browser-{}-{:?}",
            process::id(),
            browser.kind
        ));
        // Left by an earlier process of the same number, or by the attempt before.
        remove(&profile);
        fs::create_dir_all(&profile)?;
        let mut command = Command::new(&browser.program);
        match browser.kind {
            Kind::Chromium => {
                // CI runners (GitHub's Ubuntu images, containers) cannot start the browser sandbox.
                if env::var_os("CI").is_some() {
                    command.arg("--no-sandbox");
                }
                command
                    .args([
                        "--headless=new",
                        "--disable-gpu",
                        "--no-first-run",
                        "--no-default-browser-check",
                        // Those that the system installs open pages of theirs in a new profile.
                        "--disable-extensions",
                        // Console messages and errors go to stderr.
                        "--enable-logging=stderr",
                        "--v=0",
                    ])
                    .arg(format!("--user-data-dir={}", profile.display()));
            }
            Kind::Firefox => {
                fs::write(profile.join("user.js"), FIREFOX_PREFERENCES)?;
                command
                    .args(["-headless", "-no-remote", "-profile"])
                    .arg(&profile);
                // On Windows firefox.exe starts the browser and ends, unless told to wait for it.
                if cfg!(windows) {
                    command.arg("-wait-for-browser");
                }
            }
        }
        command
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // In a group of its own, to be ended whole.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .spawn()
            .with_context(|| format!("running {browser}"))?;
        let log = Arc::default();
        keep_errors(child.stdout.take().expect("piped stdout"), &log);
        keep_errors(child.stderr.take().expect("piped stderr"), &log);
        Ok(Self {
            child,
            profile,
            log,
        })
    }

    fn ended(&mut self) -> Result<Option<process::ExitStatus>> {
        Ok(self.child.try_wait()?)
    }

    fn print_log(&self) {
        let log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        if log.is_empty() {
            println!("the browser logged no console messages or errors");
            return;
        }
        println!("last browser log lines:");
        for line in log.iter() {
            println!("  {line}");
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // A process that ended has given its number back.
        if matches!(self.child.try_wait(), Ok(None)) {
            let id = self.child.id();
            let mut end = if cfg!(windows) {
                let mut end = Command::new("taskkill");
                end.args(["/T", "/F", "/PID", &id.to_string()]);
                end
            } else {
                let mut end = Command::new("kill");
                end.args(["-KILL", "--", &format!("-{id}")]);
                end
            };
            let _ = end.stdout(Stdio::null()).stderr(Stdio::null()).status();
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        remove(&self.profile);
    }
}

/// Removes a profile, whose files Windows holds for a moment after the browser ends.
fn remove(profile: &Path) {
    for _ in 0..30 {
        if fs::remove_dir_all(profile).is_ok() || !profile.exists() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Keeps the last lines of `from` that tell of an error or of the page's console.
fn keep_errors(from: impl Read + Send + 'static, log: &Arc<Mutex<VecDeque<String>>>) {
    const KEPT: usize = 15;
    let log = Arc::clone(log);
    thread::spawn(move || {
        for line in BufReader::new(from).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line);
            if ["CONSOLE", "ERROR", "console.", "JavaScript error"]
                .iter()
                .any(|told| line.contains(told))
            {
                let mut log = log.lock().unwrap_or_else(PoisonError::into_inner);
                if log.len() == KEPT {
                    log.pop_front();
                }
                log.push_back(line.trim_end().to_owned());
            }
        }
    });
}

/// The `file://` address of `path`.
pub fn file_url(path: &Path) -> String {
    let path = path
        .to_string_lossy()
        .replace('\\', "/")
        .replace(' ', "%20");
    if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    }
}
