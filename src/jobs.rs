//! Long-running work: compiling with dotnet and running tests in Unity.

use crate::game;
use crate::edit::Item;
use crate::index::snapshot;
use crate::undo;
use crate::unity::{self, Bridge, Request, State, TestLine};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone)]
pub struct Job {
    pub id: usize,
    pub what: String,
    shared: Arc<Shared>,
}

struct Shared {
    started: Instant,
    cancel: AtomicBool,
    state: Mutex<Progress>,
    done: Condvar,
}

#[derive(Default)]
struct Progress {
    note: String,
    result: Option<String>,
    took: Duration,
}

impl Job {
    pub fn note(&self, text: impl Into<String>) {
        self.shared.state.lock().unwrap().note = text.into();
    }
    pub fn cancelled(&self) -> bool {
        self.shared.cancel.load(Ordering::Relaxed)
    }
    pub fn running(&self) -> bool {
        self.shared.state.lock().unwrap().result.is_none()
    }

    /// Waits up to `wait` for the job, then describes where it stands.
    pub fn report(&self, wait: Duration) -> String {
        let s = self.shared.state.lock().unwrap();
        let (s, _) = self.shared.done.wait_timeout_while(s, wait, |s| s.result.is_none()).unwrap();
        match &s.result {
            Some(r) => format!("Job {} ({}) finished after {:.0} s\n{r}", self.id, self.what, s.took.as_secs_f64()),
            None => format!(
                "Job {} ({}) is still running after {:.0} s: {}\nAsk job_status again, or job_cancel to stop it.",
                self.id, self.what, self.shared.started.elapsed().as_secs_f64(), s.note
            ),
        }
    }
}

#[derive(Default)]
pub struct Jobs {
    list: Mutex<Vec<Job>>,
}

impl Jobs {
    pub fn get(&self, id: Option<usize>) -> Result<Job, String> {
        let list = self.list.lock().unwrap();
        match id {
            None => list.last().cloned().ok_or("No job has been started yet.".into()),
            Some(id) => list.iter().find(|j| j.id == id).cloned().ok_or(format!("There is no job {id}.")),
        }
    }

    pub fn start(&self, what: &str, work: impl FnOnce(&Job) -> Result<String, String> + Send + 'static) -> Result<Job, String> {
        let mut list = self.list.lock().unwrap();
        if let Some(j) = list.iter().find(|j| j.running()) {
            return Err(format!("Job {} ({}) is still running. Wait for it or cancel it first.", j.id, j.what));
        }
        let job = Job {
            id: list.len() + 1,
            what: what.to_string(),
            shared: Arc::new(Shared {
                started: Instant::now(),
                cancel: AtomicBool::new(false),
                state: Mutex::default(),
                done: Condvar::new(),
            }),
        };
        job.note("starting");
        list.push(job.clone());
        let j = job.clone();
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&j)));
            let text = match r {
                Ok(Ok(t)) => t,
                Ok(Err(e)) => e,
                Err(_) => "Stopped by an internal error in csunitymcp.".into(),
            };
            let mut s = j.shared.state.lock().unwrap();
            s.took = j.shared.started.elapsed();
            s.result = Some(text);
            j.shared.done.notify_all();
        });
        Ok(job)
    }

    pub fn cancel(&self, id: Option<usize>) -> Result<String, String> {
        let job = self.get(id)?;
        if !job.running() {
            return Ok(format!("Job {} had already finished.", job.id));
        }
        job.shared.cancel.store(true, Ordering::Relaxed);
        Ok(job.report(Duration::from_secs(20)))
    }
}

/// A child process whose whole tree ends with it, also when this server exits.
struct Tree {
    child: Child,
    #[cfg(windows)]
    job: windows_sys::Win32::Foundation::HANDLE,
}

impl Tree {
    fn spawn(cmd: &mut Command) -> Result<Tree, String> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.stdin(Stdio::null()).spawn().map_err(|e| format!("cannot start {:?}: {e}", cmd.get_program()))?;
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::JobObjects::*;
            // SAFETY: plain Win32 calls; the handle is checked and closed in Drop.
            let job = unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = !job.is_null()
                    && SetInformationJobObject(
                        job,
                        JobObjectExtendedLimitInformation,
                        (&raw const info).cast(),
                        size_of_val(&info) as u32,
                    ) != 0
                    && AssignProcessToJobObject(job, child.as_raw_handle() as _) != 0;
                if !ok {
                    let e = std::io::Error::last_os_error();
                    let _ = child.kill();
                    return Err(format!("cannot take control of the started process: {e}"));
                }
                job
            };
            return Ok(Tree { child, job });
        }
        #[cfg(not(windows))]
        Ok(Tree { child })
    }

    fn kill(&mut self) {
        #[cfg(windows)]
        // SAFETY: the handle is valid until Drop.
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job, 1);
        }
        #[cfg(not(windows))]
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Runs to the end. None when the job was cancelled.
    fn wait(&mut self, job: &Job, mut tick: impl FnMut()) -> Result<Option<i32>, String> {
        loop {
            if let Some(s) = self.child.try_wait().map_err(|e| e.to_string())? {
                return Ok(Some(s.code().unwrap_or(-1)));
            }
            if job.cancelled() {
                self.kill();
                return Ok(None);
            }
            tick();
            std::thread::sleep(Duration::from_millis(150));
        }
    }
}

#[cfg(windows)]
impl Drop for Tree {
    fn drop(&mut self) {
        // SAFETY: closes the handle this struct owns; ends anything still in it.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.job);
        }
    }
}

// SAFETY: the job handle is only used through &mut self or on drop.
#[cfg(windows)]
unsafe impl Send for Tree {}

/// Sends every build output to a folder outside the project.
const REDIRECT: &str = r#"<Project>
  <PropertyGroup>
    <BaseIntermediateOutputPath>$(CsumOut)\obj\$(MSBuildProjectName)\</BaseIntermediateOutputPath>
    <IntermediateOutputPath>$(BaseIntermediateOutputPath)</IntermediateOutputPath>
    <MSBuildProjectExtensionsPath>$(BaseIntermediateOutputPath)</MSBuildProjectExtensionsPath>
    <OutputPath>$(CsumOut)\bin\</OutputPath>
  </PropertyGroup>
</Project>
"#;

fn with_ext(root: &Path, ext: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)))
        .collect();
    v.sort();
    v
}

/// Scripts no .csproj mentions, and scripts a .csproj mentions that are gone.
fn project_drift(root: &Path, projects: &[PathBuf], scripts: &[String]) -> (Vec<String>, Vec<String>) {
    let item = regex::Regex::new(r#"<Compile Include="([^"]+)""#).unwrap();
    let mut listed = HashSet::new();
    let mut gone = BTreeSet::new();
    for p in projects {
        let text = std::fs::read_to_string(p).unwrap_or_default();
        for c in item.captures_iter(&text) {
            let f = c[1].replace('\\', "/").replace("&amp;", "&").replace("&apos;", "'");
            if f.starts_with("Assets/") && !root.join(&f).exists() {
                gone.insert(f.clone());
            }
            listed.insert(f.to_lowercase());
        }
    }
    let new = scripts.iter().filter(|s| !listed.contains(&s.to_lowercase())).cloned().collect();
    (new, gone.into_iter().collect())
}

pub fn compile(job: &Job, root: &Path, assembly: Option<String>, warnings: bool, scripts: Vec<String>) -> Result<String, String> {
    let projects = with_ext(root, "csproj");
    if projects.is_empty() {
        return Err("Unity has not generated any .csproj files for this project, so it cannot be compiled without Unity. In Unity: Preferences > External Tools > Regenerate project files.".into());
    }
    let target = match &assembly {
        Some(a) => {
            let a = a.trim_end_matches(".csproj");
            projects
                .iter()
                .find(|p| p.file_stem().is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case(a)))
                .cloned()
                .ok_or_else(|| {
                    let names: Vec<_> = projects.iter().filter_map(|p| p.file_stem()).map(|s| s.to_string_lossy()).collect();
                    format!("No assembly called {a}. There are: {}", names.join(", "))
                })?
        }
        None => with_ext(root, "sln")
            .into_iter()
            .chain(with_ext(root, "slnx"))
            .next()
            .ok_or("There is no .sln file. Name one assembly to compile, or regenerate project files in Unity.")?,
    };
    let base = unity::data_dir().join("build").join(unity::project_key(root));
    std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let props = base.join("redirect.props");
    std::fs::write(&props, REDIRECT).map_err(|e| e.to_string())?;
    let log_path = base.join("build.log");
    let log = std::fs::File::create(&log_path).map_err(|e| e.to_string())?;
    job.note(format!("compiling {}", target.file_name().unwrap_or_default().to_string_lossy()));
    let mut cmd = Command::new("dotnet");
    cmd.current_dir(root)
        .arg("build")
        .arg(&target)
        .args(["-nologo", "-v:q", "-clp:NoSummary", "-nodeReuse:false", "-p:UseSharedCompilation=false"])
        .arg(format!("-p:DirectoryBuildPropsPath={}", props.display()))
        .arg(format!("-p:CsumOut={}", base.display()))
        .env("DOTNET_CLI_UI_LANGUAGE", "en")
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    let Some(code) = Tree::spawn(&mut cmd)?.wait(job, || {})? else {
        return Ok("Cancelled. Nothing in the project was changed.".into());
    };
    let text = String::from_utf8_lossy(&std::fs::read(&log_path).unwrap_or_default()).into_owned();
    let (errors, warns) = messages(&text, root);
    let mut out = String::new();
    if code == 0 {
        let _ = writeln!(out, "COMPILES: no errors, {} warnings", warns.len());
    } else {
        let _ = writeln!(out, "DOES NOT COMPILE: {} errors, {} warnings", errors.len(), warns.len());
        for e in errors.iter().take(40) {
            let _ = writeln!(out, "{e}");
        }
        if errors.len() > 40 {
            let _ = writeln!(out, "... {} more errors", errors.len() - 40);
        }
        if errors.is_empty() {
            let tail: Vec<&str> = text.lines().rev().take(15).collect();
            let _ = writeln!(out, "dotnet ended with code {code}:\n{}", tail.into_iter().rev().collect::<Vec<_>>().join("\n"));
        }
    }
    if warnings {
        for w in warns.iter().take(40) {
            let _ = writeln!(out, "{w}");
        }
        if warns.len() > 40 {
            let _ = writeln!(out, "... {} more warnings", warns.len() - 40);
        }
    }
    let (new, gone) = project_drift(root, &projects, &scripts);
    for (list, why) in [
        (new, "script(s) are in no .csproj, so they were NOT checked. Unity adds new files the next time it is focused"),
        (gone, "script(s) are listed in a .csproj but no longer exist. Unity has not regenerated the project files yet"),
    ] {
        if !list.is_empty() {
            let _ = writeln!(out, "Note: {} {why}:", list.len());
            for f in list.iter().take(10) {
                let _ = writeln!(out, "  {f}");
            }
            if list.len() > 10 {
                let _ = writeln!(out, "  and {} more", list.len() - 10);
            }
        }
    }
    let _ = writeln!(out, "Checked with dotnet using Unity's generated project files; Unity itself was not involved.");
    Ok(out)
}

/// Compiler messages, each once, with paths relative to the project.
fn messages(text: &str, root: &Path) -> (Vec<String>, Vec<String>) {
    let line = regex::Regex::new(r"^\s*(.*?)(?:\((\d+)(?:,\d+)*\))?\s*:\s*(error|warning)\s+(\w+)\s*:\s*(.*?)(?:\s+\[[^\[\]]*proj\])?\s*$").unwrap();
    let base = root.to_string_lossy().replace('\\', "/").to_lowercase() + "/";
    let (mut errors, mut warns) = (vec![], vec![]);
    let mut seen = HashSet::new();
    for l in text.lines() {
        let Some(c) = line.captures(l) else { continue };
        let mut file = c[1].replace('\\', "/");
        if file.to_lowercase().starts_with(&base) {
            file = file[base.len()..].to_string();
        }
        let at = c.get(2).map(|n| format!(":{}", n.as_str())).unwrap_or_default();
        let s = format!("{file}{at}: {} {}", &c[4], &c[5]);
        if seen.insert(s.clone()) {
            if &c[3] == "error" { errors.push(s) } else { warns.push(s) }
        }
    }
    (errors, warns)
}

pub struct TestPlan {
    pub modes: Vec<bool>,
    pub tests: Vec<String>,
    /// Class names, with or without their namespace.
    pub classes: Vec<String>,
    pub assemblies: Vec<String>,
    /// They need a graphics card.
    pub graphics: bool,
}

/// Compile errors in a log of Unity, at most 30.
pub fn errors_in(log: &Path, root: &Path) -> Vec<String> {
    let text = String::from_utf8_lossy(&std::fs::read(log).unwrap_or_default()).into_owned();
    messages(&text, root).0.into_iter().take(30).collect()
}

/// Regular expressions that fit the full names of just these tests and classes.
/// Unity compares them with classes as well as with tests, and runs all tests of
/// a class that fits.
fn patterns(plan: &TestPlan) -> Vec<String> {
    let exact = plan.tests.iter().map(|t| format!("^{}$", regex::escape(t)));
    // On the command line, a semicolon would begin the next one.
    exact.chain(plan.classes.iter().map(|c| class(c) + "$")).map(|p| p.replace(';', r"\x3B")).collect()
}

/// A class inside another one is written Outer+Inner. Arguments of a fixture
/// stand behind its name.
fn class(name: &str) -> String {
    format!(r"(^|[.+]){}(<[^(]*>)?(\(.*\))?", regex::escape(name.trim()).replace(r"\.", "[.+]"))
}

/// Tests and classes that were asked for, but that no test belongs to.
fn unmatched(plan: &TestPlan, ran: &[String]) -> Vec<String> {
    let none = |p: String| regex::Regex::new(&p).is_ok_and(|r| !ran.iter().any(|n| r.is_match(n)));
    let tests = plan.tests.iter().filter(|t| !ran.contains(t));
    tests.chain(plan.classes.iter().filter(|c| none(class(c) + r"\."))).cloned().collect()
}

fn mode_name(play: bool) -> &'static str {
    if play { "PlayMode" } else { "EditMode" }
}

pub type Files = HashMap<String, (SystemTime, u64)>;

/// State of the project files. Unity rewrites its settings files without
/// changing them, so those count by content instead of by time.
pub fn files(root: &Path) -> Files {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut all = snapshot(root);
    for (p, s) in all.iter_mut().filter(|(p, _)| p.starts_with("ProjectSettings/")) {
        if let Ok(b) = std::fs::read(root.join(p)) {
            let mut h = DefaultHasher::new();
            b.hash(&mut h);
            s.0 = SystemTime::UNIX_EPOCH + Duration::from_secs(h.finish() >> 32);
        }
    }
    all
}

/// Files for its own use that Unity's performance test package deletes after
/// every test run, also when the project keeps them.
const SWEPT: [&str; 4] = [
    "Assets/Resources/PerformanceTestRunInfo.json",
    "Assets/Resources/PerformanceTestRunInfo.json.meta",
    "Assets/Resources/PerformanceTestRunSettings.json",
    "Assets/Resources/PerformanceTestRunSettings.json.meta",
];

/// Runs the tests, and tells which project files are different afterwards. Only
/// what is certain to come from the run is put back: the user may have been
/// editing at the same time.
pub fn tests(job: &Job, root: &Path, editor: Option<PathBuf>, plan: TestPlan) -> Result<String, String> {
    let before = files(root);
    let kept: Vec<(&str, Vec<u8>)> = SWEPT.iter().filter_map(|p| Some((*p, std::fs::read(root.join(p)).ok()?))).collect();
    let mut result = run_tests(job, root, editor, plan);
    let mut after = files(root);
    if result.is_ok() {
        // Unity cleans up after it has reported the results.
        job.note("tests ended; checking which project files they changed");
        for _ in 0..6 {
            std::thread::sleep(Duration::from_millis(1000));
            let now = files(root);
            let quiet = now == after;
            after = now;
            if quiet {
                break;
            }
        }
    }
    let gone: Vec<Item> =
        kept.into_iter().filter(|(p, _)| !root.join(p).exists()).map(|(p, b)| Item { path: p.into(), before: Some(b), after: None }).collect();
    if !gone.is_empty() {
        let what = format!("Unity's performance test package deleted its {} files in Assets/Resources", gone.len());
        let note = match undo::restore(root, &gone) {
            Ok(_) => {
                for i in &gone {
                    if let Some(s) = before.get(&i.path) {
                        after.insert(i.path.clone(), *s);
                    }
                }
                format!("{what}, as after every run; they were put back.\n")
            }
            Err(e) => format!("{what} ({}). NOT PUT BACK: {e}\n", gone.iter().map(|i| i.path.as_str()).collect::<Vec<_>>().join(", ")),
        };
        result = result.map(|r| r + &note).map_err(|e| format!("{e}\n{}", note.trim_end()));
    }
    match (changes(&before, &after), result) {
        (None, Ok(r)) => Ok(format!("{r}Project files: none were added, deleted or written during the run\n")),
        (None, Err(e)) => Err(e),
        (Some(c), Ok(r)) => Ok(c + &r),
        (Some(c), Err(e)) => Err(format!("{e}\n{c}")),
    }
}

pub fn changes(before: &Files, after: &Files) -> Option<String> {
    let mut lists = [
        ("deleted", before.keys().filter(|p| !after.contains_key(*p)).collect::<Vec<_>>()),
        ("added", after.keys().filter(|p| !before.contains_key(*p)).collect()),
        ("written", after.iter().filter(|(p, s)| before.get(*p).is_some_and(|b| b != *s)).map(|(p, _)| p).collect()),
    ];
    if lists.iter().all(|(_, l)| l.is_empty()) {
        return None;
    }
    let mut out = String::from("PROJECT FILES CHANGED during the run, by the game, tests or code, Unity or someone working at the same time. Nothing was put back:\n");
    for (what, list) in &mut lists {
        list.sort();
        for p in list.iter().take(20) {
            let _ = writeln!(out, "  {what} {p}");
        }
        if list.len() > 20 {
            let _ = writeln!(out, "  ... {} more {what}", list.len() - 20);
        }
    }
    Some(out)
}

fn run_tests(job: &Job, root: &Path, editor: Option<PathBuf>, plan: TestPlan) -> Result<String, String> {
    let mut out = String::new();
    let mut ran = Some(vec![]);
    let mut note = |lines: Option<&Vec<TestLine>>| match (&mut ran, lines) {
        (Some(all), Some(l)) => all.extend(l.iter().map(|l| l.name.clone())),
        _ => ran = None,
    };
    if game::can_hide(root) && editor.is_some() && game::missing(root, plan.graphics)?
        && !game::opened(job, root, editor.as_deref().unwrap(), "Editor/Headless.cs", plan.graphics, &mut out)?
    {
        return Ok("Cancelled. The Unity that was being opened was closed again.".into());
    }
    match unity::state(root)? {
        State::Batch(pid) => {
            return Err(format!("Another windowless Unity (process {pid}) is already using this project. Try again when it is done."));
        }
        State::Open(pid) => {
            let beat = Bridge::new(root).heartbeat(pid).map(|(h, _)| h);
            let bare = beat.as_ref().is_some_and(|h| h.windowless && !h.graphics);
            out.push_str(match beat {
                Some(h) if h.windowless && h.graphics => "Ran in: a Unity without a window\n",
                Some(h) if h.windowless => "Ran in: a Unity without a window and without graphics\n",
                _ => "Ran in: the Unity editor that is already open\n",
            });
            let mut failed = false;
            for play in &plan.modes {
                let done = in_editor(job, root, pid, *play, &plan, &mut out)?;
                note(done.as_ref());
                match done {
                    Some(lines) => {
                        failed |= lines.iter().any(|l| l.result == "Failed");
                        summary(mode_name(*play), &lines, &mut out);
                    }
                    None => {
                        out.push_str("Cancelled. The editor was left open.\n");
                        break;
                    }
                }
            }
            if bare && failed {
                out.push_str("If a failed test draws something or reads a picture back, run it again with graphics=true.\n");
            }
        }
        State::Closed => {
            let editor = editor.ok_or("The Unity version this project uses is not installed in Unity Hub. Set CSUNITYMCP_EDITOR to its Unity.exe.")?;
            out.push_str("Ran in: a separate Unity without a window (the project was not open)\n");
            for play in &plan.modes {
                let done = in_batch(job, root, &editor, *play, &plan)?;
                note(done.as_ref());
                match done {
                    Some(lines) => summary(mode_name(*play), &lines, &mut out),
                    None => {
                        out.push_str("Cancelled. The windowless Unity was stopped, so the project can be opened again.\n");
                        break;
                    }
                }
            }
        }
    }
    let missing = ran.map(|r| unmatched(&plan, &r)).unwrap_or_default();
    if !missing.is_empty() {
        let _ = writeln!(out, "NO TESTS FOUND for {}. Check the names, and whether mode is right.", missing.join(", "));
    }
    Ok(out)
}

fn summary(mode: &str, lines: &[TestLine], out: &mut String) {
    let count = |r: &str| lines.iter().filter(|l| l.result == r).count();
    if lines.is_empty() {
        let _ = writeln!(out, "{mode}: no tests matched");
        return;
    }
    let _ = writeln!(
        out,
        "{mode}: {} passed, {} failed, {} skipped, {} inconclusive",
        count("Passed"), count("Failed"), count("Skipped"), count("Inconclusive")
    );
    for l in lines.iter().filter(|l| l.result == "Failed").take(30) {
        let _ = writeln!(out, "FAILED {} ({:.2} s)", l.name, l.seconds);
        for t in l.message.trim().lines().take(12) {
            let _ = writeln!(out, "    {}", t.trim_end());
        }
        for t in l.stack.trim().lines().take(4) {
            let _ = writeln!(out, "    {}", t.trim());
        }
    }
    if count("Failed") > 30 {
        let _ = writeln!(out, "... {} more failures", count("Failed") - 30);
    }
    for l in lines.iter().filter(|l| l.result == "Skipped" || l.result == "Inconclusive").take(10) {
        let _ = writeln!(out, "{} {} {}", l.result.to_lowercase(), l.name, l.message.trim().lines().next().unwrap_or(""));
    }
}

/// Adds to `out` what else the user should know.
fn in_editor(job: &Job, root: &Path, pid: u32, play: bool, plan: &TestPlan, out: &mut String) -> Result<Option<Vec<TestLine>>, String> {
    const MISSING: &str = "This project is open in Unity, but the csunitymcp test add-on is not answering, so no tests were run. Either it is not installed (see README: add it to Packages/manifest.json), or Unity is busy or showing a dialog. The editor was not touched.";
    let bridge = Bridge::new(root);
    job.note("waiting for the open Unity editor to answer");
    let begun = Instant::now();
    let beat = loop {
        match bridge.heartbeat(pid) {
            Some((h, age)) if age < Duration::from_secs(5) && !h.compiling => break h,
            other => {
                if job.cancelled() {
                    return Ok(None);
                }
                // An editor that is compiling or importing is alive, just busy.
                let limit = if other.is_some() { 120 } else { 10 };
                if begun.elapsed() > Duration::from_secs(limit) {
                    return Err(MISSING.into());
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    if beat.playing {
        return Err("Unity is in Play Mode. No tests were run and the game was not stopped. play_mode stop ends it; if the user started it, only when they agree, with ask_user.".into());
    }
    if !beat.unsaved.is_empty() {
        return Err(format!("Unity has unsaved work in {}. No tests were run and nothing was saved or discarded. Save it in Unity, then ask again.", beat.unsaved.join(", ")));
    }
    // An older add-on would not know about classes and run every test.
    if !plan.classes.is_empty() && !beat.can_pick_classes {
        return Err("The csunitymcp package in this Unity project is too old to pick tests by class, so no tests were run. Update it in Window > CSUnityMCP, or give full test names.".into());
    }
    let id = format!("{}-{}-{}", std::process::id(), job.id, mode_name(play));
    let (tests, groups) = if plan.classes.is_empty() { (plan.tests.clone(), vec![]) } else { (vec![], patterns(plan)) };
    let request = Request { id: id.clone(), play_mode: play, tests, groups, assemblies: plan.assemblies.clone() };
    bridge.send(&request).map_err(|e| format!("cannot reach the add-on: {e}"))?;
    let mut asked_to_stop: Option<Instant> = None;
    let mut last_alive = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(200));
        if let Some(r) = bridge.reply(&id) {
            match r.status.as_str() {
                "progress" => job.note(format!("{} in the open editor, {} tests finished", mode_name(play), r.finished)),
                "done" if asked_to_stop.is_some() => return Ok(None),
                "done" => {
                    if !r.message.is_empty() {
                        let _ = writeln!(out, "{}", r.message);
                    }
                    return Ok(Some(r.tests));
                }
                _ => return Err(r.message),
            }
        }
        if job.cancelled() && asked_to_stop.is_none() {
            bridge.cancel(&id);
            asked_to_stop = Some(Instant::now());
        }
        if asked_to_stop.is_some_and(|t| t.elapsed() > Duration::from_secs(15)) {
            return Err("Asked Unity to stop the tests, but it has not confirmed yet. The editor was left open.".into());
        }
        if bridge.heartbeat(pid).is_some_and(|(_, age)| age < Duration::from_secs(5)) {
            last_alive = Instant::now();
        } else if last_alive.elapsed() > Duration::from_secs(20) {
            if unity::state(root)? != State::Open(pid) {
                return Err("Unity was closed or crashed while the tests were running.".into());
            }
            job.note(format!("Unity has not answered for {} s; it may be compiling or showing a dialog", last_alive.elapsed().as_secs()));
        }
    }
}

fn in_batch(job: &Job, root: &Path, editor: &Path, play: bool, plan: &TestPlan) -> Result<Option<Vec<TestLine>>, String> {
    // Unity keeps scenes here while it plays and offers them after a crash.
    let backups = root.join("Temp/__Backupscenes");
    if holds_files(&backups) {
        return Err("Unity did not close properly last time and still has scene backups for this project. No tests were run, because that could lose them. Open the project in Unity, choose whether to recover the scenes, then ask again.".into());
    }
    let dir = unity::data_dir().join("tests").join(unity::project_key(root));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let results = dir.join(format!("{}.xml", mode_name(play)));
    let log = dir.join(format!("{}.log", mode_name(play)));
    let _ = std::fs::remove_file(&results);
    let _ = std::fs::remove_file(&log);
    let mut cmd = Command::new(editor);
    cmd.args(["-runTests", "-batchmode", "-projectPath"]).arg(root);
    cmd.args(["-testPlatform", mode_name(play), "-testResults"]).arg(&results).arg("-logFile").arg(&log);
    let wanted = patterns(plan);
    if !wanted.is_empty() {
        cmd.args(["-testFilter", &wanted.join(";")]);
    }
    if !plan.assemblies.is_empty() {
        cmd.args(["-assemblyNames", &plan.assemblies.join(";")]);
    }
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    job.note(format!("{} in a windowless Unity; the project cannot be opened in Unity until this ends", mode_name(play)));
    let ended = Tree::spawn(&mut cmd)?.wait(job, || {})?;
    // There were none before this run, so any left behind are its own. Without
    // this, Unity would ask about recovering them the next time it opens.
    if backups.is_dir() && unity::state(root) == Ok(State::Closed) {
        let _ = std::fs::remove_dir_all(&backups);
    }
    let Some(code) = ended else { return Ok(None) };
    if let Ok(xml) = std::fs::read_to_string(&results) {
        return read_results(&xml).map(Some);
    }
    let text = String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()).into_owned();
    let (errors, _) = messages(&text, root);
    if !errors.is_empty() {
        return Err(format!("No tests were run: the project does not compile.\n{}", errors.iter().take(30).cloned().collect::<Vec<_>>().join("\n")));
    }
    let tail: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).rev().take(15).collect();
    Err(format!(
        "Windowless Unity ended with code {code} and left no test results. Full log: {}\n{}",
        log.display(),
        tail.into_iter().rev().collect::<Vec<_>>().join("\n")
    ))
}

pub fn holds_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some())
}

/// Reads the NUnit 3 result file Unity writes.
fn read_results(xml: &str) -> Result<Vec<TestLine>, String> {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_str(xml);
    let mut out: Vec<TestLine> = vec![];
    let mut case: Option<TestLine> = None;
    let mut inside = String::new();
    loop {
        match r.read_event().map_err(|e| format!("cannot read Unity's test results: {e}"))? {
            Event::Eof => return Ok(out),
            ev @ (Event::Start(_) | Event::Empty(_)) => {
                let empty = matches!(ev, Event::Empty(_));
                let (Event::Start(e) | Event::Empty(e)) = ev else { unreachable!() };
                inside = e.name().as_ref().to_string();
                if inside == "test-case" {
                    let mut t = TestLine { name: String::new(), result: String::new(), message: String::new(), stack: String::new(), seconds: 0.0 };
                    for a in e.attributes().flatten() {
                        let raw = a.value.to_string();
                        let v = quick_xml::escape::unescape(&raw).map(|v| v.into_owned()).unwrap_or(raw);
                        match a.key.as_ref() {
                            "fullname" => t.name = v,
                            "result" => t.result = v,
                            "duration" => t.seconds = v.parse().unwrap_or(0.0),
                            _ => {}
                        }
                    }
                    if empty { out.push(t) } else { case = Some(t) }
                }
            }
            Event::CData(c) => {
                if let Some(t) = &mut case {
                    let s = c.to_string();
                    match inside.as_str() {
                        "message" => t.message = s,
                        "stack-trace" => t.stack = s,
                        _ => {}
                    }
                }
            }
            Event::End(e) => {
                if e.name().as_ref() == "test-case" {
                    out.extend(case.take());
                }
                inside.clear();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiler_messages_are_unique_and_relative() {
        let t = "C:\\p\\Assets\\A.cs(12,5): error CS1002: ; expected [C:\\p\\X.csproj]\n  C:\\p\\Assets\\A.cs(12,5): error CS1002: ; expected [C:\\p\\X.csproj]\nAssets/B.cs(3,1): warning CS0168: unused [C:\\p\\X.csproj]\nMSBUILD : error MSB1009: Project file does not exist.\n";
        let (e, w) = messages(t, Path::new("C:/p"));
        assert_eq!(e, ["Assets/A.cs:12: CS1002 ; expected", "MSBUILD: MSB1009 Project file does not exist."]);
        assert_eq!(w, ["Assets/B.cs:3: CS0168 unused"]);
    }

    #[test]
    fn nunit_results() {
        let x = r#"<test-run><test-suite name="s"><test-case fullname="N.A" result="Passed" duration="0.5" /><test-case fullname="N.B(&quot;x&quot;)" result="Failed" duration="1"><failure><message><![CDATA[  Expected: 1]]></message><stack-trace><![CDATA[at B.cs:3]]></stack-trace></failure></test-case></test-suite></test-run>"#;
        let r = read_results(x).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!((r[1].name.as_str(), r[1].result.as_str(), r[1].message.trim()), ("N.B(\"x\")", "Failed", "Expected: 1"));
    }

    #[test]
    fn changed_files_are_listed() {
        let at = |n| (SystemTime::UNIX_EPOCH + Duration::from_secs(n), n);
        let files = |l: &[(&str, u64)]| l.iter().map(|(p, n)| (p.to_string(), at(*n))).collect::<Files>();
        let a = files(&[("Assets/a", 1), ("Assets/b", 1), ("Assets/c", 1)]);
        assert_eq!(changes(&a, &a), None);
        let c = changes(&a, &files(&[("Assets/a", 1), ("Assets/b", 2), ("Assets/d", 1)])).unwrap();
        let lines: Vec<_> = c.lines().skip(1).collect();
        assert_eq!(lines, ["  deleted Assets/c", "  added Assets/d", "  written Assets/b"]);
    }

    #[test]
    fn classes_are_picked_by_their_name_alone() {
        let plan = |tests: &[&str], classes: &[&str]| {
            let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
            patterns(&TestPlan { modes: vec![], tests: own(tests), classes: own(classes), assemblies: vec![], graphics: false })
        };
        let fits = |p: &[String], name: &str| p.iter().any(|p| regex::Regex::new(p).unwrap().is_match(name));
        let p = plan(&[], &["CartTests"]);
        assert!(["CartTests", "Shop.Tests.CartTests", "Shop.Outer+CartTests", "Shop.CartTests(\"a.b\",2)", "Shop.CartTests<Int32>"].iter().all(|n| fits(&p, n)));
        assert!(!["Shop.CartTestsMore", "Shop.MyCartTests", "Shop.CartTests.Adds", "Shop.Other(\"a.CartTests\")"].iter().any(|n| fits(&p, n)));
        assert!(fits(&plan(&[], &["Outer.Inner"]), "Shop.Outer+Inner") && !fits(&plan(&[], &["Shop.CartTests"]), "Bank.CartTests"));
        let ran = ["Shop.CartTests(\"a\").Adds".to_string(), "Shop.Outer+Inner.Deep".into()];
        let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let wanted = TestPlan { modes: vec![], tests: own(&["A.B"]), classes: own(&["CartTests", "Outer.Inner", "Outer", "Adds"]), assemblies: vec![], graphics: false };
        assert_eq!(unmatched(&wanted, &ran), ["A.B", "Outer", "Adds"]);
        let p = plan(&["A.T(\"x;y\")"], &["B"]);
        assert!(fits(&p, "A.T(\"x;y\")") && fits(&p, "N.B") && !fits(&p, "A.T(\"x;y\")2") && p.iter().all(|p| !p.contains(';')));
    }

    #[test]
    fn crash_backups_are_left_alone() {
        let d = std::env::temp_dir().join(format!("csum-backup-{}", std::process::id()));
        let backup = d.join("Temp/__Backupscenes/0.backup");
        std::fs::create_dir_all(backup.parent().unwrap()).unwrap();
        std::fs::write(&backup, "scene").unwrap();
        let root = d.clone();
        let plan = TestPlan { modes: vec![true], tests: vec![], classes: vec![], assemblies: vec![], graphics: false };
        let job = Jobs::default().start("t", move |j| tests(j, &root, Some("does-not-exist.exe".into()), plan)).unwrap();
        assert!(job.report(Duration::from_secs(20)).contains("scene backups"));
        assert!(backup.exists());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn cancelling_stops_the_process() {
        let jobs = Jobs::default();
        let j = jobs
            .start("wait", |j| {
                let mut c = Command::new("cmd");
                c.args(["/c", "ping -n 60 127.0.0.1 > nul"]);
                Ok(format!("{:?}", Tree::spawn(&mut c)?.wait(j, || {})?))
            })
            .unwrap();
        assert!(jobs.start("second", |_| Ok(String::new())).is_err());
        std::thread::sleep(Duration::from_millis(300));
        assert!(jobs.cancel(Some(j.id)).unwrap().contains("None"));
        assert!(!j.running());
    }
}
