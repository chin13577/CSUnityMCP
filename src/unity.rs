//! Finds out whether the project is really open in Unity, and talks to the
//! small editor add-on when it is.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Debug, PartialEq)]
pub enum State {
    Closed,
    Open(u32),
    /// Another windowless Unity run holds the project.
    Batch(u32),
}

fn normal(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

/// A main Unity process, not one of its helpers.
struct Editor {
    pid: u32,
    /// As given when it was started; Unity Hub gives it always.
    project: Option<String>,
    windowless: bool,
    /// Opened by a csunitymcp, so its add-on answers also without a window.
    ours: bool,
}

fn editors() -> Result<Vec<Editor>, String> {
    let mut sys = System::new().map_err(|e| format!("cannot list processes: {e}"))?;
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    let unity = sys.processes().iter().filter(|(_, p)| p.name().eq_ignore_ascii_case("Unity.exe"));
    Ok(unity.filter_map(|(pid, p)| editor(pid.as_u32(), &p.cmd().iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>())).collect())
}

fn editor(pid: u32, args: &[String]) -> Option<Editor> {
    if args.iter().any(|a| a.starts_with("AssetImportWorker")) {
        return None; // helper of an editor that is listed on its own
    }
    let at = |f: &str| args.iter().position(|a| a.eq_ignore_ascii_case(f));
    let project = at("-projectPath").and_then(|i| args.get(i + 1)).cloned();
    Some(Editor { pid, project, windowless: at("-batchMode").is_some(), ours: at(SERVER).is_some() })
}

/// Tells the add-on which csunitymcp opened its Unity.
pub const SERVER: &str = "-csunitymcpServer";

/// Judges by running processes. The lock file in Temp is ignored because it
/// survives a crash.
pub fn state(root: &Path) -> Result<State, String> {
    let begun = Instant::now();
    loop {
        let now = look(root)?;
        // One that is about to close takes no more requests; soon it is gone.
        match now {
            State::Open(pid) if begun.elapsed() < Duration::from_secs(30) && Bridge::new(root).heartbeat(pid).is_some_and(|(h, _)| h.closing) => {
                std::thread::sleep(Duration::from_millis(300));
            }
            _ => return Ok(now),
        }
    }
}

fn look(root: &Path) -> Result<State, String> {
    let instance = std::fs::read(root.join("Library/EditorInstance.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("process_id")?.as_u64());
    let mine = normal(&root.to_string_lossy());
    let mut batch = None;
    for e in editors()? {
        let here = match &e.project {
            Some(p) => normal(p) == mine,
            None => instance == Some(e.pid as u64),
        };
        if !here {
            continue;
        }
        if e.windowless && !e.ours {
            batch = Some(e.pid);
        } else {
            return Ok(State::Open(e.pid));
        }
    }
    Ok(batch.map_or(State::Closed, State::Batch))
}

/// Other projects that a csunitymcp has open without a window.
pub fn windowless_elsewhere(root: &Path) -> Vec<PathBuf> {
    let mine = normal(&root.to_string_lossy());
    let all = editors().unwrap_or_default().into_iter().filter(|e| e.windowless && e.ours);
    all.filter_map(|e| e.project).filter(|p| normal(p) != mine).map(PathBuf::from).collect()
}

fn alive(pid: u32) -> bool {
    let Ok(mut sys) = System::new() else { return true };
    let pid = sysinfo::Pid::from_u32(pid);
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::nothing());
    sys.process(pid).is_some()
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join("csunitymcp")
}

/// Folder name for a project. The add-on computes the same one.
pub fn project_key(root: &Path) -> String {
    normal(&root.to_string_lossy())
        .encode_utf16()
        .map(|c| match u8::try_from(c) {
            Ok(b) if b.is_ascii_alphanumeric() => b as char,
            _ => '_',
        })
        .collect()
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Heartbeat {
    pub pid: u32,
    pub time_ms: u64,
    pub playing: bool,
    pub compiling: bool,
    pub unsaved: Vec<String>,
    /// False for add-ons from before files could be changed.
    #[serde(default)]
    pub can_change_files: bool,
    #[serde(default)]
    pub can_play: bool,
    #[serde(default)]
    pub can_run_code: bool,
    #[serde(default)]
    pub can_pick_classes: bool,
    #[serde(default)]
    pub can_record: bool,
    #[serde(default)]
    pub can_film: bool,
    /// It has no window, and a csunitymcp opened it.
    #[serde(default)]
    pub windowless: bool,
    /// It can draw. Older add-ons do not tell, and always can.
    #[serde(default = "yes")]
    pub graphics: bool,
    /// It ends within a moment.
    #[serde(default)]
    pub closing: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub id: String,
    pub play_mode: bool,
    pub tests: Vec<String>,
    /// Regular expressions, see jobs::patterns.
    pub groups: Vec<String>,
    pub assemblies: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    pub id: String,
    /// "done", "refused" or "progress"
    pub status: String,
    pub message: String,
    pub finished: usize,
    pub tests: Vec<TestLine>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TestLine {
    pub name: String,
    /// Passed, Failed, Skipped or Inconclusive
    pub result: String,
    pub message: String,
    pub stack: String,
    pub seconds: f64,
}

#[derive(Debug, Deserialize)]
struct Swapped {
    status: String,
    message: String,
}

/// Why a request to the add-on brought no answer.
#[derive(Debug)]
pub enum Miss {
    Busy,
    Withdrawn,
    Unconfirmed,
    /// Unity ended while it was asked.
    Gone,
    Failed(String),
}

pub struct Bridge {
    pub dir: PathBuf,
}

impl Bridge {
    pub fn new(root: &Path) -> Self {
        Bridge { dir: data_dir().join("bridge").join(project_key(root)) }
    }

    fn read<T: serde::de::DeserializeOwned>(&self, name: &str) -> Option<T> {
        serde_json::from_slice(&std::fs::read(self.dir.join(name)).ok()?).ok()
    }

    /// Lets the CSUnityMCP window in Unity show that this server is running.
    pub fn announce(&self) {
        let info = serde_json::json!({"pid": std::process::id(), "version": env!("CARGO_PKG_VERSION")});
        let _ = std::fs::create_dir_all(&self.dir);
        let _ = std::fs::write(self.dir.join("server.json"), info.to_string());
    }

    /// The add-on's last sign of life and how long ago it was.
    pub fn heartbeat(&self, pid: u32) -> Option<(Heartbeat, Duration)> {
        let h: Heartbeat = self.read("editor.json")?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
        let age = Duration::from_millis(now.saturating_sub(h.time_ms));
        (h.pid == pid).then_some((h, age))
    }

    pub fn send(&self, r: &Request) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let _ = std::fs::remove_file(self.dir.join("reply.json"));
        let _ = std::fs::remove_file(self.dir.join("cancel.txt"));
        let tmp = self.dir.join("request.tmp");
        std::fs::write(&tmp, serde_json::to_vec(r)?)?;
        std::fs::rename(tmp, self.dir.join("request.json"))
    }

    pub fn reply(&self, id: &str) -> Option<Reply> {
        self.read::<Reply>("reply.json").filter(|r| r.id == id)
    }

    /// Waits until the add-on answers and Unity is not compiling.
    pub fn ready(&self, pid: u32, busy: Duration, stop: &dyn Fn() -> bool) -> Option<Heartbeat> {
        let begun = Instant::now();
        loop {
            match self.heartbeat(pid) {
                Some((h, age)) if age < Duration::from_secs(5) && !h.compiling => return Some(h),
                other if stop() || begun.elapsed() > (if other.is_some() { busy } else { Duration::from_secs(10) }) => return None,
                _ => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    }

    /// Hands the add-on one request file and waits for its answer. A request that
    /// is not picked up is withdrawn, so it cannot take effect later.
    pub fn exchange<T: serde::de::DeserializeOwned>(
        &self,
        pid: u32,
        ask: &str,
        answer: &str,
        mut body: serde_json::Value,
        finish: Duration,
        stop: &dyn Fn() -> bool,
    ) -> Result<T, Miss> {
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let id = format!("{}-{}", std::process::id(), now.as_nanos());
        let file = self.dir.join(ask);
        body["id"] = id.clone().into();
        // The add-on tells when it is of another version.
        body["server"] = env!("CARGO_PKG_VERSION").into();
        body["timeMs"] = (now.as_millis() as u64).into();
        let tmp = self.dir.join(format!("{id}.tmp"));
        std::fs::write(&tmp, body.to_string()).map_err(|e| Miss::Failed(e.to_string()))?;
        let begun = Instant::now();
        // Another session may just be asking too. Its request is picked up within a
        // moment, and a link, unlike a move, never takes its place.
        let put = loop {
            match std::fs::hard_link(&tmp, &file) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists || file.exists() => {
                    if stop() || begun.elapsed() > Duration::from_secs(3) {
                        break Err(Miss::Busy);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                // Some drives have no links.
                Err(_) => break std::fs::rename(&tmp, &file).map_err(|e| Miss::Failed(e.to_string())),
                Ok(()) => break Ok(()),
            }
        };
        let _ = std::fs::remove_file(&tmp);
        put?;
        let begun = Instant::now();
        let mut taken = false;
        let mut looked = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(50));
            if let Some(v) = self.read::<serde_json::Value>(answer).filter(|v| v["id"] == id.as_str()) {
                return serde_json::from_value(v).map_err(|e| Miss::Failed(e.to_string()));
            }
            if looked.elapsed() > Duration::from_secs(3) {
                looked = Instant::now();
                if !alive(pid) {
                    let _ = std::fs::remove_file(&file);
                    return Err(Miss::Gone);
                }
            }
            taken |= !file.exists();
            // Withdrawing works only while Unity has not picked it up.
            if !taken && (stop() || begun.elapsed() > finish.min(Duration::from_secs(20))) {
                if std::fs::remove_file(&file).is_ok() {
                    return Err(Miss::Withdrawn);
                }
                taken = true;
            }
            if stop() || begun.elapsed() > finish {
                return Err(Miss::Unconfirmed);
            }
        }
    }

    /// Has the open editor replace one file and load it again. The editor checks
    /// for unsaved work and writes in one go, so nothing can come in between.
    pub fn swap(&self, pid: u32, path: &str, before: &[u8], after: &[u8]) -> Result<(), String> {
        let beat = self.ready(pid, Duration::from_secs(60), &|| false).ok_or("This project is open in Unity, but the csunitymcp add-on is not answering, so nothing was written. Either it is not installed, or Unity is busy or showing a dialog.")?;
        if !beat.can_change_files {
            return Err("The csunitymcp package in this Unity project is too old to change files safely. Nothing was written. Update it in Window > CSUnityMCP.".into());
        }
        let name = format!("{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        let (old, new) = (self.dir.join(format!("{name}.before")), self.dir.join(format!("{name}.after")));
        let done = std::fs::write(&old, before).and_then(|_| std::fs::write(&new, after)).map_err(|e| Miss::Failed(e.to_string())).and_then(|_| {
            let body = serde_json::json!({"path": path, "before": old, "after": new});
            self.exchange::<Swapped>(pid, "swap.json", "swapped.json", body, Duration::from_secs(90), &|| false)
        });
        // An unconfirmed change may still need them.
        if !matches!(done, Err(Miss::Unconfirmed)) {
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::remove_file(&new);
        }
        match done {
            Ok(r) if r.status == "done" => Ok(()),
            Ok(r) => Err(r.message),
            Err(Miss::Busy) => Err("Unity has not finished an earlier change yet. Nothing was written. Try again.".into()),
            Err(Miss::Withdrawn) => Err("Unity did not react, so the change was withdrawn. Nothing was written. It may be busy or showing a dialog.".into()),
            Err(Miss::Unconfirmed) => Err("Unity took the change but has not confirmed it. Check the file and the Unity window before going on.".into()),
            Err(Miss::Gone) => Err("Unity was closed or crashed before it confirmed the change. Check the file before going on.".into()),
            Err(Miss::Failed(e)) => Err(format!("cannot reach the add-on, nothing was written: {e}")),
        }
    }

    /// Withdraws a request that was not picked up yet and asks a running one to stop.
    pub fn cancel(&self, id: &str) {
        let _ = std::fs::remove_file(self.dir.join("request.json"));
        let _ = std::fs::write(self.dir.join("cancel.txt"), id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_ignores_case_and_slashes() {
        assert_eq!(project_key(Path::new("C:\\Works\\My Game\\")), project_key(Path::new("c:/works/my game")));
        assert_eq!(project_key(Path::new("C:/a-b")), "c__a_b");
    }

    #[test]
    fn kinds_of_unity_are_told_apart() {
        let kind = |line: &str| editor(1, &line.split(' ').map(String::from).collect::<Vec<_>>()).map(|e| (e.project.unwrap_or_default(), e.windowless, e.ours));
        assert_eq!(kind("Unity.exe -projectpath C:/g"), Some(("C:/g".into(), false, false)));
        assert_eq!(kind("Unity.exe -batchmode -projectPath C:/g -runTests"), Some(("C:/g".into(), true, false)));
        assert_eq!(kind("Unity.exe -projectPath C:/g -batchmode -nographics -csunitymcpServer 7"), Some(("C:/g".into(), true, true)));
        assert_eq!(kind("Unity.exe -adb2 -batchMode -name AssetImportWorker0 -projectPath C:/g"), None);
    }

    #[test]
    fn a_leftover_lock_file_is_not_an_open_project() {
        let d = std::env::temp_dir().join(format!("csum-lock-{}", std::process::id()));
        std::fs::create_dir_all(d.join("Temp")).unwrap();
        std::fs::create_dir_all(d.join("Library")).unwrap();
        std::fs::write(d.join("Temp/UnityLockfile"), "").unwrap();
        // A process id that is alive but is not Unity.
        std::fs::write(d.join("Library/EditorInstance.json"), format!("{{\"process_id\": {}}}", std::process::id())).unwrap();
        assert_eq!(state(&d).unwrap(), State::Closed);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn requests_of_two_sessions_do_not_collide() {
        let dir = std::env::temp_dir().join(format!("csum-turns-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (bridge, file) = (Bridge { dir: dir.clone() }, dir.join("ask.json"));
        let ask = |finish, stop: &dyn Fn() -> bool| {
            bridge.exchange::<serde_json::Value>(std::process::id(), "ask.json", "answer.json", serde_json::json!({"op": "look"}), Duration::from_millis(finish), stop)
        };
        // The other session's request is still there when ours comes.
        std::fs::write(&file, "other").unwrap();
        let (seen, answers) = (file.clone(), dir.join("answer.json"));
        let unity = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            let first = std::fs::read_to_string(&seen).unwrap();
            std::fs::remove_file(&seen).unwrap();
            while !seen.exists() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let ours: serde_json::Value = serde_json::from_slice(&std::fs::read(&seen).unwrap()).unwrap();
            std::fs::remove_file(&seen).unwrap();
            std::fs::write(answers, serde_json::json!({"id": ours["id"], "did": ours["op"]}).to_string()).unwrap();
            first
        });
        assert_eq!(ask(5000, &|| false).unwrap()["did"], "look");
        assert_eq!(unity.join().unwrap(), "other");
        // One that nobody picks up is taken back, and nothing is left behind.
        assert!(matches!(ask(100, &|| false), Err(Miss::Withdrawn)));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::write(&file, "other").unwrap();
        assert!(matches!(ask(5000, &|| true), Err(Miss::Busy)));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "other");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
