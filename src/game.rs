//! Plays the game in the Unity editor, looks at it, uses its UI and reads the
//! console. All of it goes through the add-on; Unity is opened when needed.

use crate::jobs::{changes, files, holds_files, Files, Job};
use crate::unity::{self, Bridge, Miss, State};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    pub status: String,
    pub message: String,
    pub scene: String,
    pub playing: bool,
    pub paused: bool,
    pub ours: bool,
    /// The user started it and agreed to have it used.
    #[serde(default)]
    pub shared: bool,
    #[serde(default)]
    pub unsaved: String,
    pub launched: bool,
    pub width: u32,
    pub height: u32,
    pub game_seconds: f64,
    pub elements: Vec<Element>,
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub references: Vec<String>,
    /// Stored values that keep something from being seen, see query::behind.
    #[serde(default)]
    pub causes: Vec<String>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct Element {
    pub path: String,
    pub kind: String,
    pub label: String,
    pub problem: String,
    /// It can be clicked, but not be seen: why.
    #[serde(default)]
    pub unseen: String,
}

impl Answer {
    pub fn describe(&self) -> String {
        if !self.playing {
            return format!("The game is not running. Open in Unity: {}", self.scene);
        }
        format!(
            "The game is {}{}, started by {}, {:.0} s ago. Scenes: {}",
            if self.paused { "PAUSED" } else { "running" },
            if self.paused { " (Error Pause in Unity's console does this; play_mode resume continues)" } else { "" },
            if self.ours { "csunitymcp" } else if self.shared { "the user, who agreed to have it used" } else { "the user" },
            self.game_seconds,
            self.scene
        )
    }
}

#[derive(Default)]
pub struct Game {
    /// Project files as they were before the game was started.
    before: Mutex<Option<Files>>,
}

/// Why a request was of no use.
struct Refused {
    /// Unity was busy, so the same request may do later.
    later: bool,
    why: String,
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        Refused { later: false, why }
    }
}

/// Sends one request to the add-on of an open editor.
pub fn ask(root: &Path, body: Value, finish: Duration, job: Option<&Job>) -> Result<Answer, String> {
    ask_until(root, body, finish, &|| job.is_some_and(Job::cancelled))
}

/// The same; gives up as soon as `stop` says so.
pub fn ask_until(root: &Path, body: Value, finish: Duration, stop: &dyn Fn() -> bool) -> Result<Answer, String> {
    request(root, body, finish, stop).map_err(|r| r.why)
}

fn request(root: &Path, mut body: Value, finish: Duration, stop: &dyn Fn() -> bool) -> Result<Answer, Refused> {
    let pid = match unity::state(root)? {
        State::Open(pid) => pid,
        State::Batch(pid) => return Err(format!("A windowless Unity (process {pid}) is using this project. Try again when it is done.").into()),
        State::Closed => return Err("This project is not open in Unity. play_mode with action=start opens it.".to_string().into()),
    };
    let bridge = Bridge::new(root);
    let beat = bridge.ready(pid, Duration::from_secs(60), stop).ok_or(Refused {
        later: true,
        why: "This project is open in Unity, but the csunitymcp add-on is not answering. Either it is not installed, or Unity is busy or showing a dialog. Nothing was done.".into(),
    })?;
    let code = body["op"].as_str().is_some_and(|o| o.starts_with("code"));
    // An older add-on would take pictures by real time without a word.
    let steps = body["op"] == "record" || body["fps"].as_u64().is_some_and(|f| f > 0);
    let video = body["video"] == true;
    if !beat.graphics && (video || ["shot", "sizes", "film"].iter().any(|o| body["op"] == *o)) {
        let first = if beat.playing { "play_mode stop, then start" } else { "play_mode start" };
        return Err(format!("This Unity runs without graphics to save memory, so there is no picture. {first} with graphics=true plays the game in one that can draw, still without a window.").into());
    }
    if !beat.can_play || code && !beat.can_run_code || steps && !beat.can_record || video && !beat.can_film {
        return Err("The csunitymcp package in this Unity project is too old for this. Update it in Window > CSUnityMCP.".to_string().into());
    }
    body["scene"] = body.get("scene").cloned().unwrap_or(json!(""));
    let a: Answer = bridge.exchange(pid, "ask.json", "answer.json", body, finish, stop).map_err(|m| Refused {
        later: matches!(m, Miss::Busy | Miss::Withdrawn | Miss::Unconfirmed),
        why: match m {
            Miss::Busy => "Unity has not finished an earlier request yet. Try again.".to_string(),
            Miss::Withdrawn => "Unity did not react, so the request was withdrawn. It may be busy or showing a dialog.".into(),
            Miss::Unconfirmed => "Unity took the request but has not confirmed it. It may be loading or showing a dialog. play_mode with action=status tells more.".into(),
            Miss::Gone => "Unity was closed or crashed meanwhile. console_log shows the last messages.".into(),
            Miss::Failed(e) => format!("cannot reach the add-on: {e}"),
        },
    })?;
    if a.status == "done" { Ok(a) } else { Err(a.message.into()) }
}

const SHORT: Duration = Duration::from_secs(40);

impl Game {
    pub fn start(&self, job: &Job, root: &Path, editor: Option<PathBuf>, scene: Option<String>, graphics: bool) -> Result<String, String> {
        let before = files(root);
        let mut out = String::new();
        let editor = editor.ok_or("The Unity version this project uses is not installed in Unity Hub. Set CSUNITYMCP_EDITOR to its Unity.exe.");
        if missing(root, graphics)? && !opened(job, root, &editor?, "Editor/GameControl.cs", graphics, &mut out)? {
            return Ok("Cancelled. The Unity that was being opened was closed again.".into());
        }
        job.note("starting the game");
        let from = last_log(root);
        let a = ask(root, json!({"op": "play", "scene": scene.unwrap_or_default()}), Duration::from_secs(300), Some(job)).map_err(|e| format!("{out}{e}"))?;
        *self.before.lock().unwrap_or_else(|e| e.into_inner()) = Some(before);
        std::thread::sleep(Duration::from_millis(1500));
        let _ = writeln!(out, "{}", a.describe());
        for n in &a.notes {
            let _ = writeln!(out, "{n}");
        }
        out.push_str(&problems(root, from));
        Ok(out)
    }

    /// `theirs`: the user agreed to stop a game they started themselves.
    /// `again`: only if a new one can be started after it.
    pub fn stop(&self, root: &Path, theirs: bool, again: bool) -> Result<String, String> {
        let a = ask(root, json!({"op": "stop", "theirs": theirs, "again": again}), Duration::from_secs(90), None)?;
        let mut out = if a.message.is_empty() { "The game was stopped.\n".to_string() } else { format!("{}\n", a.message) };
        if let Some(before) = self.before.lock().unwrap_or_else(|e| e.into_inner()).take() {
            std::thread::sleep(Duration::from_millis(500));
            out.push_str(&changes(&before, &files(root)).unwrap_or("Project files: none changed since the game was started\n".into()));
        }
        if a.launched {
            let windowless = heartbeat(root).is_some_and(|h| h.windowless);
            out.push_str(if windowless { "Unity is still open, without a window. " } else { "Unity is still open, minimised. " });
            out.push_str(if windowless { WINDOWLESS_ENDS } else { "It closes when this session ends, or with play_mode close_unity." });
            out.push('\n');
        }
        Ok(out)
    }

    pub fn close(&self, root: &Path) -> Result<String, String> {
        ask(root, json!({"op": "quit"}), SHORT, None)?;
        Ok(if ended(root)? { "The Unity that csunitymcp had opened is closed." } else { "Unity is closing, but has not ended yet." }.into())
    }
}

/// What of the user's is open in Unity.
#[derive(Default)]
pub struct Theirs {
    /// A game that they started is running.
    pub game: bool,
    /// They agreed before to have that game used.
    pub shared: bool,
    pub unsaved: String,
}

pub fn theirs(root: &Path) -> Result<Theirs, String> {
    match unity::state(root)? {
        State::Closed => Ok(Theirs::default()),
        _ => ask(root, json!({"op": "status"}), SHORT, None).map(|a| Theirs { game: a.playing && !a.ours, shared: a.shared, unsaved: a.unsaved }),
    }
}

pub fn status(root: &Path) -> Result<String, String> {
    match unity::state(root)? {
        State::Closed => Ok("The project is not open in Unity.".into()),
        _ => ask(root, json!({"op": "status"}), SHORT, None).map(|a| a.describe()),
    }
}

pub fn resume(root: &Path) -> Result<String, String> {
    ask(root, json!({"op": "resume"}), SHORT, None).map(|a| a.describe())
}

/// The Game view as a JPEG, and what is known about it.
pub fn picture(root: &Path) -> Result<(String, Vec<u8>), String> {
    let a = ask(root, json!({"op": "shot"}), SHORT, None)?;
    let file = Bridge::new(root).dir.join("shot.jpg");
    let bytes = std::fs::read(&file).map_err(|e| format!("cannot read the picture: {e}"))?;
    Ok((format!("Game view, {}x{} pixels. {}", a.width, a.height, a.describe()), bytes))
}

/// Checks and writes down sizes as the add-on takes them.
fn size_list(sizes: &[[u32; 2]]) -> Result<String, String> {
    if sizes.is_empty() || sizes.len() > 8 || sizes.iter().flatten().any(|s| !(64..=8192).contains(s)) {
        return Err("sizes takes 1 to 8 pairs of width and height, each from 64 to 8192.".into());
    }
    Ok(sizes.iter().map(|[w, h]| format!("{w}x{h}")).collect::<Vec<_>>().join(","))
}

fn sheet(root: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(Bridge::new(root).dir.join("pictures/sheet.jpg")).map_err(|e| format!("cannot read the picture: {e}"))
}

/// The Game view in several sizes, on one sheet.
pub fn sizes(root: &Path, sizes: &[[u32; 2]]) -> Result<(String, Vec<u8>), String> {
    let list = size_list(sizes)?;
    let a = ask(root, json!({"op": "sizes", "text": list}), Duration::from_secs(20 + 12 * sizes.len() as u64), None)?;
    Ok((format!("Game view in {} sizes; its own size was put back. In full size until the next such call:\n  {}\n{}", a.text, a.notes.join("\n  "), a.describe()), sheet(root)?))
}

/// Pictures over some time, on one sheet, from right after a click if one is given.
/// With `fps`, by the time of the game, which goes on by the same step in every frame.
pub fn film(root: &Path, frames: u32, seconds: f64, fps: Option<u32>, click: Option<String>) -> Result<(String, Vec<u8>), String> {
    let (frames, seconds) = (frames.clamp(2, 30), seconds.clamp(0.05, 10.0));
    let what = click.as_ref().map_or(String::new(), |c| format!(" right after a click on {c}"));
    let body = json!({"op": "film", "count": frames, "seconds": seconds, "fps": fps.unwrap_or(0), "target": click.unwrap_or_default()});
    let longest = seconds * if fps.is_some() { 6.0 } else { 1.0 };
    let a = ask(root, body, Duration::from_secs(longest as u64 + 30), None)
        .map_err(|e| e.replace("the same call with ask_user uses it", "ui_action with ask_user=true uses it, and this call works after that"))?;
    let few = match fps {
        _ if a.text == frames.to_string() => "",
        Some(_) => " There are no more frames in that time; a higher fps gives more.",
        None => " The game drew too slowly for all of them.",
    };
    let time = fps.map_or("its real time".to_string(), |f| format!("its game time, at {f} frames per second"));
    Ok((format!("{} of {frames} pictures over {seconds} s{what}, each with {time}.{few}\n{}", a.text, a.describe()), sheet(root)?))
}

/// Real sizes of a UI object and what is in it, and which stored values keep
/// parts of it from being seen.
pub fn measure(root: &Path, target: &str) -> Result<(String, Vec<String>), String> {
    ask(root, json!({"op": "measure", "target": target}), SHORT, None).map(|a| (a.text, a.causes))
}

/// Whether something has not moved, grown or faded in between two looks: x and y
/// in pixels, the scale both ways, and how strongly it is drawn.
fn rests(before: &str, now: &str) -> bool {
    let read = |t: &str| t.split(' ').filter_map(|n| n.parse::<f64>().ok()).collect::<Vec<_>>();
    let (a, b) = (read(before), read(now));
    a.len() == b.len() && a.iter().zip(&b).enumerate().all(|(i, (a, b))| (a - b).abs() <= if i < 2 { 2.0 } else { 0.03 * a.abs().max(b.abs()) })
}

/// Looks again and again until something is so in the running game.
pub fn wait(job: &Job, root: &Path, until: &str, target: &str, limit: Duration) -> Result<String, String> {
    let from = last_log(root);
    let begun = Instant::now();
    let mut why;
    let mut first = true;
    // Since when it has been so, and since when it has stood where it is.
    let (mut so, mut still): (Option<Instant>, Option<(String, Instant)>) = (None, None);
    loop {
        match request(root, json!({"op": "look", "text": until, "target": target}), Duration::from_secs(10), &|| job.cancelled()) {
            _ if job.cancelled() => return Ok("Waiting was cancelled. The game goes on.".into()),
            Ok(a) if a.how == "yes" => {
                let since = *so.get_or_insert_with(Instant::now);
                if still.as_ref().is_none_or(|s| !rests(&s.0, &a.message)) {
                    still = Some((a.message.clone(), Instant::now()));
                }
                // What slides, pops or fades in can be used once that is over. Some
                // things never rest.
                let steady = a.message.is_empty() || still.as_ref().is_some_and(|s| s.1.elapsed() > Duration::from_millis(250));
                if steady || since.elapsed() > Duration::from_secs(3) {
                    let what = match until {
                        "gone" => format!("Gone: {}", a.text),
                        "scene" => format!("Loaded: {}", a.text),
                        "usable" => format!("Usable: {}", a.text),
                        _ => format!("To be seen: {}", a.text),
                    };
                    let how = if !steady {
                        ". It keeps moving"
                    } else if first && until == "gone" {
                        ". It was so from the start; for something that is still to come, wait until it is shown first"
                    } else {
                        ""
                    };
                    return Ok(format!("{what}{how}.\n{}\n{}", a.describe(), problems(root, from)));
                }
                why = format!("{} is there, but still moves or fades in", a.text);
            }
            Ok(a) => {
                (so, still) = (None, None);
                why = a.text;
            }
            Err(r) if !r.later => return Err(format!("{}\n{}", r.why, problems(root, from))),
            Err(r) => why = r.why,
        }
        first = false;
        if begun.elapsed() >= limit {
            break;
        }
        job.note(format!("not so yet: {why}"));
        std::thread::sleep(Duration::from_millis(200));
    }
    let now = ask(root, json!({"op": "ui"}), SHORT, None).map(|a| {
        let ready: Vec<&str> = a.elements.iter().filter(|e| e.problem.is_empty()).map(|e| e.path.as_str()).collect();
        let more = if ready.len() > 10 { format!(" and {} more", ready.len() - 10) } else { String::new() };
        format!("{}\nCan be used now: {}{more}", a.describe(), if ready.is_empty() { "nothing".into() } else { ready[..ready.len().min(10)].join(", ") })
    });
    Err(format!("NOT SO after {:.0} s: {why}\n{}\n{}", begun.elapsed().as_secs_f64(), now.unwrap_or_else(|e| e), problems(root, from)))
}

pub fn elements(root: &Path, contains: Option<&str>) -> Result<String, String> {
    let a = ask(root, json!({"op": "ui"}), SHORT, None)?;
    let want = contains.unwrap_or("").to_lowercase();
    let list: Vec<&Element> =
        a.elements.iter().filter(|e| e.path.to_lowercase().contains(&want) || e.label.to_lowercase().contains(&want)).collect();
    let (ready, other): (Vec<&Element>, Vec<&Element>) = list.into_iter().partition(|e| e.problem.is_empty());
    let mut out = format!("{} can be used now, {} cannot. Scenes: {}\n", ready.len(), other.len(), a.scene);
    for e in ready.iter().chain(&other).take(120) {
        let label = e.label.replace('\n', " ");
        let label = if label.is_empty() { String::new() } else { format!(" \"{}\"", label.chars().take(60).collect::<String>()) };
        let why = if !e.problem.is_empty() {
            format!("  [{}]", e.problem)
        } else if !e.unseen.is_empty() {
            format!("  (reacts, but cannot be seen: {})", e.unseen)
        } else {
            String::new()
        };
        let _ = writeln!(out, "{} ({}){label}{why}", e.path, e.kind);
    }
    if ready.len() + other.len() > 120 {
        let _ = writeln!(out, "... {} more; narrow it down with target", ready.len() + other.len() - 120);
    }
    Ok(out)
}

pub fn act(root: &Path, op: &str, target: Option<String>, text: Option<String>, at: Option<(f64, f64)>, theirs: bool) -> Result<String, String> {
    let from = last_log(root);
    let (x, y) = at.unwrap_or_default();
    let name = target.clone().unwrap_or(format!("position {x:.0}, {y:.0}"));
    let a = ask(root, json!({"op": op, "target": target.unwrap_or_default(), "text": text.unwrap_or_default(), "at": at.is_some(), "x": x, "y": y, "theirs": theirs}), SHORT, None)?;
    let remark = if a.text.is_empty() { String::new() } else { format!("\n{}", a.text) };
    // Give the game a moment to react, so errors it causes are reported here.
    std::thread::sleep(Duration::from_millis(900));
    let after = status(root).unwrap_or_else(|e| e);
    Ok(format!("Done: {op} {name}{remark}\n{after}\n{}", problems(root, from)))
}

const PACKAGE: &str = "com.csunitymcp.testbridge";

/// The version that a git address names, such as "...#v0.9.0".
fn pinned(from: &str) -> Option<(u32, u32, u32)> {
    let version = from.rsplit_once('#')?.1.trim_start_matches('v');
    let mut parts = version.split('.').map(|p| p.parse().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

/// Where the project's add-on can be, and the version that the project asks for if it
/// tells one. None: the project does not use the add-on. No places: not downloaded yet.
fn package(root: &Path) -> Option<(Vec<PathBuf>, Option<(u32, u32, u32)>)> {
    let packages = root.join("Packages");
    let manifest: Value = std::fs::read(packages.join("manifest.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if packages.join(PACKAGE).is_dir() {
        return Some((vec![packages.join(PACKAGE)], None));
    }
    let from = manifest["dependencies"][PACKAGE].as_str()?;
    if let Some(path) = from.strip_prefix("file:") {
        return Some((vec![packages.join(path)], None));
    }
    let cached = std::fs::read_dir(root.join("Library/PackageCache")).into_iter().flatten().flatten();
    let places = cached.filter(|d| d.file_name().to_string_lossy().starts_with(&format!("{PACKAGE}@"))).map(|d| d.path()).collect();
    Some((places, pinned(from)))
}

/// Why opening Unity would be of no use: without the add-on, or with one from
/// before the game could be played, nothing could control or close it.
fn unusable(root: &Path, needs: &str) -> Option<String> {
    let Some((places, _)) = package(root) else {
        return Some("The csunitymcp package is not installed in this Unity project, so Unity was not opened. The README of csunitymcp tells how to add it.".into());
    };
    // Not downloaded yet: Unity fetches it while opening.
    if places.is_empty() || places.iter().any(|p| p.join(needs).is_file()) {
        return None;
    }
    Some("The csunitymcp package in this Unity project is too old for this, so Unity was not opened. Open the project and update it in Window > CSUnityMCP.".into())
}

/// Whether the project's add-on surely works without a window. An older one would never
/// answer there, and nobody could see why.
fn knows_windowless(root: &Path) -> bool {
    match package(root) {
        Some((_, Some(version))) => version >= (0, 9, 0) && unusable(root, "Editor/Headless.cs").is_none(),
        Some((places, None)) => places.iter().any(|p| p.join("Editor/Headless.cs").is_file()),
        None => false,
    }
}

/// Does `work` and adds what a Unity that had to close with unsaved work left behind, also
/// when the work fails, is cancelled, or finds the project open already. It is told once.
pub fn telling(root: &Path, work: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    let result = work();
    let notice = Bridge::new(root).dir.join("unsaved.txt");
    let Ok(left) = std::fs::read_to_string(&notice) else { return result };
    let _ = std::fs::remove_file(&notice);
    let add = |r: String| format!("TELL THE USER: a Unity that csunitymcp had opened left something that is not in the project. {}\n{r}", left.trim_end());
    result.map(add).map_err(add)
}

const WINDOWLESS_ENDS: &str = "It closes by itself when it has not been used for 2 minutes, or with play_mode close_unity. Until then the user cannot open the project.";

/// The last sign of life of the Unity that has this project open.
fn heartbeat(root: &Path) -> Option<unity::Heartbeat> {
    let Ok(State::Open(pid)) = unity::state(root) else { return None };
    Bridge::new(root).heartbeat(pid).map(|(h, _)| h)
}

/// Moves the scene backups of a Unity that crashed out of the project, where it would ask
/// about them. They are kept, because they could still be the user's.
fn set_aside(root: &Path, backups: &Path, notice: &Path) -> std::io::Result<()> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let folder = unity::data_dir().join("unsaved").join(unity::project_key(root)).join(format!("crash-{now}"));
    copy_all(backups, &folder)?;
    let mut old = std::fs::read_to_string(notice).unwrap_or_default();
    let _ = writeln!(old, "Unity crashed. The scene backups it left are in {}. A copy with the ending .unity instead of .backup can be opened as a scene.", folder.display());
    std::fs::write(notice, old)?;
    std::fs::remove_dir_all(backups)
}

/// Copies, because the project can be on another drive.
fn copy_all(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_all(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Waits for a Unity that was told to close. False if that takes too long.
fn ended(root: &Path) -> Result<bool, String> {
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_secs(40) {
        if unity::state(root)? == State::Closed {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    Ok(false)
}

/// Whether this project has an add-on that works without a window. The user can
/// switch that off for projects that need one.
pub fn can_hide(root: &Path) -> bool {
    std::env::var_os("CSUNITYMCP_WINDOW").is_none_or(|v| v.is_empty() || v == "0") && knows_windowless(root)
}

/// Whether a Unity has to be opened first: there is none, or only ours that cannot draw.
pub fn missing(root: &Path, graphics: bool) -> Result<bool, String> {
    Ok(unity::state(root)? == State::Closed || graphics && heartbeat(root).is_some_and(|h| h.windowless && !h.graphics))
}

/// Opens Unity if there is none that will do. False: cancelled meanwhile.
pub fn opened(job: &Job, root: &Path, editor: &Path, needs: &str, graphics: bool, out: &mut String) -> Result<bool, String> {
    if !missing(root, graphics)? {
        return Ok(true);
    }
    if unity::state(root)? != State::Closed {
        job.note("closing the Unity that cannot draw");
        // With `again` it closes only if nothing is unsaved.
        ask(root, json!({"op": "quit", "again": true}), SHORT, None).map_err(|e| format!("The Unity that is open runs without graphics, and cannot be replaced by one with graphics now: {e}"))?;
        if !ended(root)? {
            return Err("The Unity without graphics is closing, but has not ended yet. Try again.".into());
        }
    }
    let hidden = can_hide(root);
    let Some(took) = open(job, root, editor, needs, hidden, graphics)? else { return Ok(false) };
    let took = took.as_secs_f64();
    let _ = if hidden {
        writeln!(out, "Unity was closed, so csunitymcp opened it without a window{} ({took:.0} s). {WINDOWLESS_ENDS}", if graphics { "" } else { " and without graphics" })
    } else {
        writeln!(out, "Unity was closed, so csunitymcp opened it minimised ({took:.0} s). It closes when this session ends, or with play_mode close_unity.")
    };
    Ok(true)
}

/// Opens the project in a Unity that ends with this server: without a window if
/// `hidden`, otherwise minimised.
fn open(job: &Job, root: &Path, editor: &Path, needs: &str, hidden: bool, graphics: bool) -> Result<Option<Duration>, String> {
    if let Some(why) = unusable(root, needs) {
        return Err(why);
    }
    let (backups, bridge) = (root.join("Temp/__Backupscenes"), Bridge::new(root));
    // The add-on leaves this mark while nobody but csunitymcp has the project open.
    if hidden && holds_files(&backups) && bridge.dir.join("windowless").exists() {
        set_aside(root, &backups, &bridge.dir.join("unsaved.txt")).map_err(|e| format!("Unity did not close properly last time, and the scene backups it left in {} could not be moved: {e}. It was not opened.", backups.display()))?;
    }
    if holds_files(&backups) {
        return Err("Unity did not close properly last time and still has scene backups for this project. It was not opened, because it would wait for an answer about them. Open it yourself and choose whether to recover the scenes.".into());
    }
    let dir = unity::data_dir().join("editor").join(unity::project_key(root));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let log = dir.join("Editor.log");
    let begun = Instant::now();
    let mut cmd = Command::new(editor);
    cmd.arg("-projectPath").arg(root).arg("-logFile").arg(&log).arg(unity::SERVER).arg(std::process::id().to_string());
    if hidden {
        // Unity starts several helpers for importing, and each takes as much memory as a
        // small editor. One is the fewest it accepts; this leaves the user's settings alone.
        cmd.arg("-batchmode").args(["-desiredWorkerCount", "1"]);
        if !graphics {
            cmd.arg("-nographics");
        }
        if let Some(idle) = std::env::var("CSUNITYMCP_IDLE_SECONDS").ok().filter(|s| s.parse::<u32>().is_ok()) {
            cmd.arg("-csunitymcpIdle").arg(idle);
        }
        if let Some(patience) = std::env::var("CSUNITYMCP_UNSAVED_SECONDS").ok().filter(|s| s.parse::<u32>().is_ok()) {
            cmd.arg("-csunitymcpPatience").arg(patience);
        }
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", editor.display()))?;
    let pid = child.id();
    let mut windows = vec![];
    loop {
        // Often, because Unity's loading screen takes the keyboard from whatever
        // the user is typing in until it is hidden.
        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(25));
            if !hidden {
                minimise(pid, &mut windows);
            }
        }
        job.note(format!("opening the project in Unity, {:.0} s so far", begun.elapsed().as_secs_f64()));
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            let errors = crate::jobs::errors_in(&log, root);
            if !errors.is_empty() {
                return Err(format!("Unity could not be opened: the project does not compile.\n{}", errors.join("\n")));
            }
            return Err(format!("Unity ended while opening the project ({s}). Its log: {}", log.display()));
        }
        if bridge.heartbeat(pid).is_some_and(|(h, age)| !h.compiling && age < Duration::from_secs(2)) {
            return Ok(Some(begun.elapsed()));
        }
        // Until it has answered once, nobody can have worked in it.
        if job.cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        if begun.elapsed() > Duration::from_secs(1200) {
            if hidden {
                // Nobody could see or close it.
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Unity without a window has been opening the project for 20 minutes without the csunitymcp add-on answering, so it was stopped. Its log: {}", log.display()));
            }
            return Err(format!("Unity has been opening the project for 20 minutes without the csunitymcp add-on answering. It may show a dialog, for instance about compile errors, or the package is not installed. It was left open. Its log: {}", log.display()));
        }
    }
}

/// Minimises each window of the process once and hides the loading screen, so
/// that they do not get in the way.
/// Dialogs are left visible, because someone has to answer them.
#[cfg(windows)]
fn minimise(pid: u32, done: &mut Vec<isize>) {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe extern "system" fn each(w: HWND, list: LPARAM) -> windows_sys::core::BOOL {
        // SAFETY: `list` is the vector handed to EnumWindows below.
        unsafe { (*(list as *mut Vec<isize>)).push(w as isize) };
        1
    }
    let mut all: Vec<isize> = vec![];
    // SAFETY: plain Win32 calls on window handles, which may have become invalid;
    // the calls then just fail.
    unsafe {
        EnumWindows(Some(each), &raw mut all as LPARAM);
        for w in all {
            let mut owner = 0;
            GetWindowThreadProcessId(w as HWND, &mut owner);
            let style = GetWindowLongW(w as HWND, GWL_STYLE) as u32;
            if owner != pid || IsWindowVisible(w as HWND) == 0 {
                continue;
            }
            let mut name = [0u16; 32];
            let len = GetClassNameW(w as HWND, name.as_mut_ptr(), name.len() as i32).max(0) as usize;
            if String::from_utf16_lossy(&name[..len]) == "UnitySplashWindow" {
                ShowWindowAsync(w as HWND, SW_HIDE);
            } else if style & WS_MINIMIZEBOX != 0 && !done.contains(&w) {
                ShowWindowAsync(w as HWND, SW_SHOWMINNOACTIVE);
                done.push(w);
            }
        }
    }
}
#[cfg(not(windows))]
fn minimise(_: u32, _: &mut Vec<isize>) {}

// ---- Console

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    n: u32,
    count: u32,
    time_ms: u64,
    #[serde(rename = "type")]
    kind: String,
    message: String,
    stack: String,
    playing: bool,
}

pub struct Wanted {
    pub all: bool,
    pub contains: Option<String>,
    pub since: Option<u32>,
    pub limit: usize,
    pub stack: bool,
}

fn read(root: &Path) -> Option<Vec<Line>> {
    let file = Bridge::new(root).dir.join("console.ndjson");
    let text = |p: PathBuf| std::fs::read(p).ok().map(|b| String::from_utf8_lossy(&b).into_owned());
    let now = text(file.clone())?;
    let old = text(file.with_extension("ndjson.old")).unwrap_or_default();
    Some(old.lines().chain(now.lines()).filter_map(|l| serde_json::from_str(l).ok()).collect())
}

pub fn last_log(root: &Path) -> u32 {
    // The add-on writes four times a second.
    std::thread::sleep(Duration::from_millis(300));
    read(root).and_then(|l| l.last().map(|l| l.n)).unwrap_or(0)
}

fn is_problem(l: &Line) -> bool {
    l.kind != "Log" && l.kind != "Warning"
}

/// First line in the stack that lies in the project's own scripts.
fn place(l: &Line) -> Option<String> {
    let at = regex::Regex::new(r"(?:\(at |in )?(?:\S:)?[^\s():]*?(Assets/[^:()]+\.cs):(\d+)").ok()?;
    let stack = l.stack.replace('\\', "/");
    at.captures(&stack).map(|c| format!("{}:{}", &c[1], &c[2]))
}

fn show(lines: &[Line], limit: usize, stack: bool, out: &mut String) {
    // The same message from the same place counts as one.
    let mut groups: Vec<(Line, u32)> = vec![];
    for l in lines {
        match groups.iter_mut().find(|(g, _)| g.kind == l.kind && g.message == l.message && g.stack == l.stack) {
            Some((g, c)) => {
                *c += l.count;
                (g.n, g.time_ms) = (l.n, l.time_ms);
            }
            None => groups.push((l.clone(), l.count)),
        }
    }
    groups.sort_by_key(|(g, _)| g.n);
    let skipped = groups.len().saturating_sub(limit);
    if skipped > 0 {
        let _ = writeln!(out, "... {skipped} older ones not shown");
    }
    for (l, count) in &groups[skipped..] {
        let message = l.message.trim();
        let short: String = message.chars().take(if stack { 4000 } else { 600 }).collect();
        let _ = write!(out, "{} {short}", if l.kind == "Log" { "Log:".into() } else { format!("{}:", l.kind.to_uppercase()) });
        if short.len() < message.len() {
            out.push_str("...");
        }
        if *count > 1 {
            let _ = write!(out, "  (x{count})");
        }
        if let Some(p) = place(l) {
            let _ = write!(out, "  at {p}");
        }
        out.push_str(if l.playing { "\n" } else { "  [not in Play Mode]\n" });
        if stack {
            for s in l.stack.lines().filter(|s| !s.trim().is_empty()).take(15) {
                let _ = writeln!(out, "    {}", s.trim());
            }
        }
    }
}

/// Errors since `from`, for answers about something else.
fn problems(root: &Path, from: u32) -> String {
    let lines: Vec<Line> = read(root).unwrap_or_default().into_iter().filter(|l| l.n > from && is_problem(l)).collect();
    if lines.is_empty() {
        return "Console: no new errors\n".into();
    }
    let mut out = "Console, new errors:\n".to_string();
    show(&lines, 5, false, &mut out);
    out
}

/// Whether two messages are the same sentence about different things: most of
/// the words are equal at the start and the end, once quoted names, paths and
/// numbers are left out.
fn alike(a: &str, b: &str) -> bool {
    a == b || {
        let (a, b): (Vec<&str>, Vec<&str>) = (a.split_whitespace().collect(), b.split_whitespace().collect());
        let least = a.len().min(b.len());
        let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        let end = a.iter().rev().zip(b.iter().rev()).take(least - start).take_while(|(x, y)| x == y).count();
        start + end >= 4 && (start + end) * 10 >= a.len().max(b.len()) * 7
    }
}

/// Warnings, one line for each kind of message.
fn show_warnings(lines: &[Line], limit: usize, out: &mut String) {
    let names = regex::Regex::new(r#"'[^']*'|"[^"]*"|\S*[/\\]\S*|\d+"#).unwrap();
    let mut groups: Vec<(String, &Line, u32)> = vec![];
    for l in lines {
        let shape = names.replace_all(l.message.lines().next().unwrap_or(""), "*").into_owned();
        match groups.iter_mut().find(|(s, _, _)| alike(s, &shape)) {
            Some((_, _, c)) => *c += l.count,
            None => groups.push((shape, l, l.count)),
        }
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.2));
    for (_, l, count) in groups.iter().take(limit) {
        let more = if *count > 1 { format!("  (and {} more like it)", count - 1) } else { String::new() };
        let place = place(l).map_or(String::new(), |p| format!("  at {p}"));
        let _ = writeln!(out, "WARNING: {}{place}{more}", short(l.message.trim(), 300));
    }
    if groups.len() > limit {
        let _ = writeln!(out, "... {} other kinds of warnings; console_log with all=true shows them", groups.len() - limit);
    }
}

fn short(text: &str, most: usize) -> String {
    let cut: String = text.chars().take(most).collect();
    if cut.len() < text.len() { cut + "..." } else { cut }
}

/// Everything the console got since `from`: errors and logs one by one,
/// warnings by kind, so that they do not push the others out.
pub fn messages(root: &Path, from: u32) -> String {
    let lines: Vec<Line> = read(root).unwrap_or_default().into_iter().filter(|l| l.n > from).collect();
    if lines.is_empty() {
        return "Console: nothing new\n".into();
    }
    let mut out = "Console:\n".to_string();
    let (warnings, others): (Vec<Line>, Vec<Line>) = lines.into_iter().partition(|l| l.kind == "Warning");
    let (errors, logs): (Vec<Line>, Vec<Line>) = others.into_iter().partition(is_problem);
    show(&errors, 20, false, &mut out);
    show(&logs, 20, false, &mut out);
    show_warnings(&warnings, 5, &mut out);
    out
}

pub fn console(root: &Path, w: Wanted) -> Result<String, String> {
    let open = matches!(unity::state(root)?, State::Open(_));
    if open {
        std::thread::sleep(Duration::from_millis(300));
    }
    let Some(all) = read(root) else {
        return Err("No console messages have been recorded. The csunitymcp package has to be installed in this Unity project, in version 0.3.0 or later, and Unity opened once.".into());
    };
    let last = all.last().map_or(0, |l| l.n);
    let since = w.since.unwrap_or(0);
    let want = w.contains.as_deref().unwrap_or("").to_lowercase();
    let lines: Vec<Line> = all
        .into_iter()
        .filter(|l| l.n > since && (w.all || is_problem(l)) && (l.message.to_lowercase().contains(&want) || l.stack.to_lowercase().contains(&want)))
        .collect();
    let mut out = String::new();
    if !open {
        out.push_str("Unity is not open; these are from the last time it was.\n");
    }
    if lines.is_empty() {
        let _ = writeln!(out, "No {} since {}.", if w.all { "messages" } else { "errors" }, if since > 0 { format!("message {since}") } else { "Unity was opened".into() });
    }
    show(&lines, w.limit, w.stack, &mut out);
    let _ = writeln!(out, "To see only newer messages next time: since={last}");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_add_on_that_can_is_opened_without_a_window() {
        let root = std::env::temp_dir().join(format!("csunitymcp-pinned-{}", std::process::id()));
        let asks = |from: &str| {
            std::fs::create_dir_all(root.join("Packages")).unwrap();
            std::fs::write(root.join("Packages/manifest.json"), json!({"dependencies": {PACKAGE: from}}).to_string()).unwrap();
        };
        let git = "https://example.com/x.git?path=/unity/y";
        // Nothing is downloaded yet, so only the version tells.
        for (from, can) in [("#v0.8.0", false), ("#v0.9.0", true), ("#1.0.0", true), ("#main", false), ("#v0.9", false), ("", false)] {
            asks(&format!("{git}{from}"));
            assert_eq!(knows_windowless(&root), can, "{from}");
            assert!(unusable(&root, "Editor/GameControl.cs").is_none(), "{from}");
        }
        let cached = root.join("Library/PackageCache").join(format!("{PACKAGE}@1234/Editor"));
        std::fs::create_dir_all(&cached).unwrap();
        asks(&format!("{git}#main"));
        assert!(!knows_windowless(&root));
        std::fs::write(cached.join("Headless.cs"), "").unwrap();
        assert!(knows_windowless(&root));
        // It is about to be replaced by an older one.
        asks(&format!("{git}#v0.8.0"));
        assert!(!knows_windowless(&root));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn what_was_left_is_told_once_and_also_after_a_failure() {
        let root = std::env::temp_dir().join(format!("csunitymcp-telling-{}", std::process::id()));
        let dir = Bridge::new(&root).dir;
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("unsaved.txt"), "Copies are in X.\n").unwrap();
        let first = telling(&root, || Err("It failed.".into())).unwrap_err();
        assert!(first.starts_with("TELL THE USER") && first.ends_with("Copies are in X.\nIt failed."));
        assert_eq!(telling(&root, || Ok("Fine.".into())), Ok("Fine.".into()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn everything_in_a_folder_is_copied() {
        let dir = std::env::temp_dir().join(format!("csunitymcp-copy-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("from/deep")).unwrap();
        std::fs::write(dir.join("from/0.backup"), "a").unwrap();
        std::fs::write(dir.join("from/deep/1.backup"), "b").unwrap();
        copy_all(&dir.join("from"), &dir.join("to/new")).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("to/new/0.backup")).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(dir.join("to/new/deep/1.backup")).unwrap(), "b");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn repeated_messages_are_counted_and_placed() {
        let l = |n, m: &str, s: &str| Line { n, count: 2, time_ms: 0, kind: "Error".into(), message: m.into(), stack: s.into(), playing: true };
        let stack = "UnityEngine.Debug:LogError (object)\nShop:Buy () (at Assets/Script/My Shop/Shop.cs:42)\n";
        let mut out = String::new();
        show(&[l(1, "a", stack), l(2, "b", "  at X.Y () in C:\\g\\Assets\\X.cs:7 "), l(3, "a", stack)], 9, false, &mut out);
        assert_eq!(out, "ERROR: b  (x2)  at Assets/X.cs:7\nERROR: a  (x4)  at Assets/Script/My Shop/Shop.cs:42\n");
    }

    #[test]
    fn what_slides_pops_or_fades_in_does_not_rest() {
        assert!(rests("100 200 1 1 1", "101 199 1.02 1 1"));
        for now in ["100 210 1 1 1", "100 200 1.1 1.1 1", "100 200 1 1 0.8", "100 200 1 1", ""] {
            assert!(!rests("100 200 1 1 1", now), "{now}");
        }
        // The first step out of nothing counts, however small.
        assert!(!rests("100 200 0 0 1", "100 200 0.01 0.01 1"));
    }

    #[test]
    fn sizes_are_checked() {
        assert_eq!(size_list(&[[1206, 2622], [64, 8192]]).unwrap(), "1206x2622,64x8192");
        assert!(size_list(&[]).is_err() && size_list(&[[0, 100]]).is_err() && size_list(&[[100, 100]; 9]).is_err());
    }

    #[test]
    fn warnings_about_different_things_become_one_line() {
        let l = |n, m: &str| Line { n, count: 1, time_ms: 0, kind: "Warning".into(), message: m.into(), stack: "".into(), playing: false };
        let mut out = String::new();
        let all = [
            l(1, "Atlas Icons is using compressed format, which may look bad"),
            l(2, "Shader 'A/B' has 3 errors"),
            l(3, "Atlas Big Buttons is using compressed format, which may look bad"),
            l(4, "Shader \"C D\" has 12 errors"),
            l(5, "Atlas Map is using compressed format, which may look bad"),
            l(6, "Something else"),
        ];
        show_warnings(&all, 2, &mut out);
        assert_eq!(out, "WARNING: Atlas Icons is using compressed format, which may look bad  (and 2 more like it)\nWARNING: Shader 'A/B' has 3 errors  (and 1 more like it)\n... 1 other kinds of warnings; console_log with all=true shows them\n");
        assert!(!alike("Cannot open file", "Cannot close file") && !alike("a", "b"));
    }

    #[test]
    fn unity_is_opened_only_for_a_package_that_can_play() {
        let root = std::env::temp_dir().join(format!("csunitymcp-package-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let manifest = |deps: &str| {
            std::fs::create_dir_all(root.join("Packages")).unwrap();
            std::fs::write(root.join("Packages/manifest.json"), format!("{{\"dependencies\":{{{deps}}}}}")).unwrap();
        };
        let git = format!("\"{PACKAGE}\":\"https://github.com/x/y.git?path=/unity/{PACKAGE}#v0.3.0\"");
        let cached = |name: &str, file: &str| {
            let dir = root.join(format!("Library/PackageCache/{PACKAGE}@{name}/Editor"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(file), "").unwrap();
        };
        manifest("");
        assert!(unusable(&root, "Editor/GameControl.cs").unwrap().contains("not installed"));
        manifest(&git);
        assert_eq!(unusable(&root, "Editor/GameControl.cs"), None, "not downloaded yet");
        cached("0123456789ab", "TestBridge.cs");
        assert!(unusable(&root, "Editor/GameControl.cs").unwrap().contains("too old"));
        cached("ba9876543210", "GameControl.cs");
        assert_eq!(unusable(&root, "Editor/GameControl.cs"), None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
