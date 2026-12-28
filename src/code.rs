//! Compiles C# with the compiler that ships with Unity, outside the project,
//! and has the add-on run it in the editor.

use crate::edit::History;
use crate::game::{self, Answer};
use crate::jobs::{changes, files, Job};
use crate::undo::Kept;
use crate::unity::Bridge;
use serde_json::json;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const USINGS: [&str; 10] = [
    "using System;",
    "using System.Collections.Generic;",
    "using System.IO;",
    "using System.Linq;",
    "using UnityEditor;",
    "using UnityEditor.SceneManagement;",
    "using UnityEngine;",
    "using UnityEngine.SceneManagement;",
    "using Object = UnityEngine.Object;",
    "using Random = UnityEngine.Random;",
];

/// Puts the statements into a method. `using` lines at the top move out of it,
/// and line numbers in messages stay those of the given code.
/// `awaits`: the statements themselves may use await.
fn wrap(code: &str, awaits: bool) -> String {
    let own = regex::Regex::new(r"^\s*using\s+(static\s+)?[\w.]+(\s*=\s*[\w.<>, ]+)?\s*;").unwrap();
    let mut head: Vec<String> = USINGS.iter().map(|s| s.to_string()).collect();
    let mut body = vec![];
    let mut top = true;
    for line in code.replace("\r\n", "\n").split('\n') {
        let mut rest = line;
        while top && let Some(m) = own.find(rest) {
            let using = m.as_str().trim().to_string();
            if !head.contains(&using) {
                head.push(using);
            }
            rest = &rest[m.end()..];
        }
        let nothing = rest.trim().is_empty() || rest.trim_start().starts_with("//");
        top &= nothing;
        // Code after them keeps its column.
        let taken = line[..line.len() - rest.len()].chars().count();
        body.push(if taken > 0 && nothing { String::new() } else { " ".repeat(taken) + rest });
    }
    let mark = if calls_record(code) { "public static System.Action Record = () => { };\n" } else { "" };
    let kind = if awaits { "async System.Threading.Tasks.Task<object>" } else { "object" };
    format!(
        "{}\npublic static class CodeFromAI\n{{\npublic static System.Threading.CancellationToken Stop;\n{mark}public static {kind} Run()\n{{\n#line 1 \"code\"\n{}\n#line hidden\nreturn null;\n}}\n}}\n",
        head.join("\n"),
        body.join("\n")
    )
}

/// Whether the code tells when a recording is to begin, see record.rs. In
/// run_csharp that does nothing, so the same file can be used for both.
pub fn calls_record(code: &str) -> bool {
    regex::Regex::new(r"(^|[^.\w])Record\s*\(\s*\)").unwrap().is_match(code)
}

/// Code that is kept in a file.
pub fn read(root: &Path, file: &str) -> Result<String, String> {
    let path = root.join(file);
    let len = std::fs::metadata(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?.len();
    if len > 1 << 20 {
        return Err(format!("{} is too large to be code to run.", path.display()));
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let text = String::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8 text.", path.display()))?;
    Ok(text.trim_start_matches('\u{feff}').to_string())
}

/// Calls in the code that would save or throw away what the user has not saved.
pub fn endangers(code: &str) -> Vec<&'static str> {
    const CALLS: [&str; 12] = [
        "SaveAssets", "SaveOpenScenes", "SaveScene", "SaveCurrentModifiedScenesIfUserWantsTo", "OpenScene", "NewScene", "CloseScene",
        "RestoreSceneManagerSetup", "ExecuteMenuItem",
        // Leaving Prefab Mode makes Unity ask about the changes, and wait.
        "GoToMainStage", "GoBackToPreviousStage", "OpenPrefab",
    ];
    let word = |c: &str| regex::Regex::new(&format!(r"\b{c}\s*\(")).is_ok_and(|r| r.is_match(code));
    CALLS.into_iter().filter(|c| word(c) || *c == "SaveScene" && word("SaveScenes")).collect()
}

/// The dotnet program and C# compiler inside a Unity installation.
fn compiler(editor: &Path) -> Option<(PathBuf, PathBuf)> {
    let data = editor.parent()?.join("Data");
    let sdks = std::fs::read_dir(data.join("DotNetSdk/sdk")).ok().into_iter().flatten().flatten();
    let new = sdks.map(|d| (data.join("DotNetSdk/dotnet.exe"), d.path().join("Roslyn/bincore/csc.dll")));
    let old = (data.join("NetCoreRuntime/dotnet.exe"), data.join("DotNetSdkRoslyn/csc.dll"));
    new.chain([old]).find(|(a, b)| a.is_file() && b.is_file())
}

/// Files of one run, removed at the end.
struct Work(PathBuf);
impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn compile(editor: &Path, dir: &Path, name: &str, code: &str, references: &[String]) -> Result<PathBuf, String> {
    let awaits = regex::Regex::new(r"\bawait\b").unwrap().is_match(code);
    let done = build(editor, dir, name, &wrap(code, awaits), references);
    // Some things, such as ref variables, are only allowed where nothing is
    // awaited. The await may stand in a function inside the code.
    if awaits && done.is_err() && let Ok(dll) = build(editor, dir, name, &wrap(code, false), references) {
        return Ok(dll);
    }
    done
}

fn build(editor: &Path, dir: &Path, name: &str, wrapped: &str, references: &[String]) -> Result<PathBuf, String> {
    let (dotnet, csc) = compiler(editor).ok_or(format!("No C# compiler was found in the Unity installation of {}.", editor.display()))?;
    let (source, out, args) = (dir.join("code.cs"), dir.join(format!("{name}.dll")), dir.join("code.rsp"));
    let mut rsp = String::from("-nologo -nostdlib -target:library -debug:portable -langversion:9 -nowarn:0162,0168,0219,1701,1702,1998,4014,8632 -utf8output\n");
    let _ = writeln!(rsp, "\"-out:{}\"", out.display());
    for r in references {
        let _ = writeln!(rsp, "\"-r:{r}\"");
    }
    let _ = writeln!(rsp, "\"{}\"", source.display());
    std::fs::write(&source, format!("\u{feff}{wrapped}")).and_then(|_| std::fs::write(&args, rsp)).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&dotnet);
    cmd.arg(&csc).arg("-noconfig").arg(format!("@{}", args.display())).stdin(Stdio::null());
    cmd.env("DOTNET_CLI_UI_LANGUAGE", "en").env("DOTNET_CLI_TELEMETRY_OPTOUT", "1");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    let done = cmd.output().map_err(|e| format!("cannot start the C# compiler: {e}"))?;
    if done.status.success() && out.is_file() {
        return Ok(out);
    }
    let text = String::from_utf8_lossy(&done.stdout);
    let text = text.replace(&format!("{}\\", dir.display()), "");
    let mut errors: Vec<&str> = text.lines().filter(|l| l.contains("error ")).take(20).collect();
    if errors.is_empty() {
        errors = text.lines().take(20).collect();
    }
    Err(format!("The code does not compile, so nothing was run. Line and column:\n{}", errors.join("\n")))
}

pub const NO_EDITOR: &str = "The Unity version this project uses is not installed in Unity Hub. Set CSUNITYMCP_EDITOR to its Unity.exe.";

/// Code that Unity can run now.
pub struct Ready {
    pub dll: PathBuf,
    playing: bool,
    work: Work,
}

/// None when the job was cancelled.
pub fn prepare(job: &Job, root: &Path, editor: &Path, code: &str, beside: bool) -> Result<Option<Ready>, String> {
    job.note("waiting for Unity to be ready");
    let ready = game::ask(root, json!({"op": "code prepare", "theirs": beside}), Duration::from_secs(300), Some(job))?;
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let name = format!("CodeFromAI{time}");
    let work = Work(Bridge::new(root).dir.join(&name));
    std::fs::create_dir_all(&work.0).map_err(|e| e.to_string())?;
    job.note("compiling the code");
    let dll = compile(editor, &work.0, &name, code, &ready.references)?;
    Ok((!job.cancelled()).then_some(Ready { dll, playing: ready.playing, work }))
}

/// How the code ended; `when` it was stopped, if it was.
pub fn outcome(a: &Answer, when: &str) -> String {
    match (a.how.as_str(), a.text.trim_end()) {
        ("returned", t) => format!("The code ran. Result:\n{t}\n"),
        ("threw", t) => format!("THE CODE FAILED part way; what it did before that stays done:\n{t}\n"),
        ("left", "") => format!("NOT WAITED FOR any longer, {when}. What the code waits for has not ended and MAY STILL GO ON in Unity. Code that passes Stop on as its CancellationToken can be stopped.\n"),
        ("left", t) => format!("NOT WAITED FOR any longer: {t} What it did before that stays done.\n"),
        (_, "") => format!("THE CODE WAS STOPPED {when}; what it did before that stays done.\n"),
        (_, t) => format!("THE CODE WAS STOPPED: {t} What it did before that stays done.\n"),
    }
}

pub fn run(job: &Job, root: &Path, editor: Option<PathBuf>, code: &str, seconds: u64, beside: bool, graphics: bool) -> Result<String, String> {
    let editor = editor.ok_or(NO_EDITOR)?;
    let mut out = String::new();
    if !game::opened(job, root, &editor, "Editor/CodeRunner.cs", graphics, &mut out)? {
        return Ok("Cancelled. The Unity that was being opened was closed again.".into());
    }
    let Some(ready) = prepare(job, root, &editor, code, beside).map_err(|e| format!("{out}{e}"))? else {
        return Ok("Cancelled before the code was run.".into());
    };
    let before = files(root);
    let kept = (!ready.playing).then(|| Kept::take(root, &before));
    let from = game::last_log(root);
    job.note("running the code in Unity");
    // What it did has to be reported in any case, so this waits on when it is
    // cancelled. The add-on looks for this file while the code is waiting.
    let (cancel, told) = (ready.work.0.join("cancel"), std::cell::Cell::new(false));
    let tell = || {
        if job.cancelled() && !told.replace(true) {
            let _ = std::fs::write(&cancel, "");
        }
        false
    };
    let a = game::ask_until(root, json!({"op": "code run", "target": ready.dll, "seconds": seconds, "theirs": beside}), Duration::from_secs(seconds + 60), &tell).map_err(|e| format!("{out}{e}"))?;
    let when = if told.get() { "because the job was cancelled".to_string() } else { format!("after {seconds} s") };
    out.push_str(&outcome(&a, &when));
    for n in &a.notes {
        let _ = writeln!(out, "{n}");
    }
    out.push_str(&game::messages(root, from));
    // The game writes its own files, so changes are only told apart outside it.
    if !a.playing {
        let after = files(root);
        out.push_str(&changes(&before, &after).unwrap_or("Project files: none changed\n".into()));
        let (items, lost) = kept.map(|k| k.compare(root, &before, &after)).unwrap_or_default();
        if !items.is_empty() {
            let _ = match History::new(root).add_all(&items) {
                Ok(n) => writeln!(out, "These are change {n}. change_undo with change={n} puts back {}.", if lost.is_empty() { "all files in Assets" } else { "the files in Assets except those below" }),
                Err(e) => writeln!(out, "NO UNDO: {e}"),
            };
        }
        if !lost.is_empty() {
            let _ = writeln!(out, "CANNOT BE PUT BACK by change_undo ({}), because they are too large or git has not got them: {}", lost.len(), lost.iter().take(10).cloned().collect::<Vec<_>>().join(", "));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_that_save_or_close_are_found() {
        assert_eq!(endangers("AssetDatabase.SaveAssets (); EditorSceneManager.OpenScene(\"a\");"), ["SaveAssets", "OpenScene"]);
        assert_eq!(endangers("StageUtility.GoToMainStage();"), ["GoToMainStage"]);
        assert!(endangers("AssetDatabase.SaveAssetIfDirty(m); MyOpenScene(1);").is_empty());
    }

    #[test]
    fn code_is_read_from_a_file() {
        let root = std::env::temp_dir().join(format!("csunitymcp-code-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.cs"), "\u{feff}return 1; // ก").unwrap();
        std::fs::write(root.join("b.cs"), [0xff, 0xfe, 0]).unwrap();
        assert_eq!(read(&root, "a.cs").unwrap(), "return 1; // ก");
        assert_eq!(read(Path::new("C:/elsewhere"), root.join("a.cs").to_str().unwrap()).unwrap(), "return 1; // ก");
        assert!(read(&root, "b.cs").unwrap_err().contains("not UTF-8") && read(&root, "c.cs").unwrap_err().contains("cannot open"));
        std::fs::remove_dir_all(&root).unwrap();
        assert!(wrap("await X();", true).contains("async System.Threading.Tasks.Task<object> Run()"));
        assert!(wrap("Load();\nRecord();", false).contains("System.Action Record") && !wrap("log.Record(); MyRecord();", false).contains("System.Action Record"));
    }

    #[test]
    fn using_lines_move_out_and_line_numbers_stay() {
        let wrap = |code| super::wrap(code, false);
        let w = wrap("// note\nusing System.Text;\nusing System.Linq;\n\nusing (var s = File.OpenRead(\"x\")) { }\nreturn 1;");
        let (head, body) = w.split_once("#line 1 \"code\"\n").unwrap();
        assert!(head.contains("using System.Text;") && head.matches("using System.Linq;").count() == 1);
        assert_eq!(body.split("\n#line hidden").next().unwrap(), "// note\n\n\n\nusing (var s = File.OpenRead(\"x\")) { }\nreturn 1;");
        assert!(wrap("var a = 1;\nusing var s = X();").contains("var a = 1;\nusing var s = X();"));
        let w = wrap("using TMPro; using UnityEngine.UI; // both\nusing System.Text; var a = 1; using var s = X();");
        let (head, body) = w.split_once("#line 1 \"code\"\n").unwrap();
        assert!(head.contains("using TMPro;\nusing UnityEngine.UI;\nusing System.Text;\n"));
        assert!(body.starts_with(&format!("\n{} var a = 1; using var s = X();\n", " ".repeat(18))), "{body}");
        assert!(wrap("using var s = X();").contains("#line 1 \"code\"\nusing var s"));
    }
}
