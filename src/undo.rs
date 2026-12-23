//! Remembers what files were like before C# code ran, and puts them back.
//! Earlier contents come from git, or from copies of files that git has not got.

use crate::edit::Item;
use crate::game;
use crate::jobs::Files;
use crate::unity::{self, Bridge, State};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const MOST: u64 = 50 << 20;

fn git(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut cmd = Command::new("git");
    // Without the lock, looking never writes to the repository.
    cmd.arg("--no-optional-locks").arg("-C").arg(root).args(args).stdin(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    let out = cmd.output().ok()?;
    out.status.success().then_some(out.stdout)
}

/// Copies of the files in Assets that differ from the last commit. The others
/// can be had from that commit later.
pub struct Kept {
    commit: Option<String>,
    copies: HashMap<String, Vec<u8>>,
}

impl Kept {
    pub fn take(root: &Path, files: &Files) -> Kept {
        let text = |b: Vec<u8>| String::from_utf8_lossy(&b).trim().to_string();
        let commit = git(root, &["rev-parse", "HEAD"]).map(text);
        let prefix = git(root, &["rev-parse", "--show-prefix"]).map(text).unwrap_or_default();
        let list = commit.as_ref().and_then(|_| git(root, &["status", "--porcelain", "-z", "-uall", "--no-renames", "--", "Assets"]));
        // Without a usable list every file would have to be copied.
        let Some(list) = list else { return Kept { commit: None, copies: HashMap::new() } };
        let mut copies = HashMap::new();
        let mut size = 0;
        for entry in String::from_utf8_lossy(&list).split('\0') {
            let Some(path) = entry.get(3..).and_then(|p| p.strip_prefix(prefix.as_str())) else { continue };
            let Some((_, len)) = files.get(path) else { continue };
            size += len;
            if size > 4 * MOST {
                break;
            }
            if let Ok(b) = std::fs::read(root.join(path)) {
                copies.insert(path.to_string(), b);
            }
        }
        Kept { commit, copies }
    }

    fn get(&self, root: &Path, path: &str, len: u64) -> Option<Vec<u8>> {
        if let Some(b) = self.copies.get(path) {
            return Some(b.clone());
        }
        let name = format!("{}:./{path}", self.commit.as_ref()?);
        // Git may keep other line ends than the file had, or only a pointer to
        // it. The size tells which of the two forms the file was in.
        [&["cat-file", "blob", &name][..], &["cat-file", "--filters", &name]]
            .iter()
            .find_map(|args| git(root, args).filter(|b| b.len() as u64 == len))
    }

    /// What changed in Assets, and the files whose earlier contents are lost.
    pub fn compare(&self, root: &Path, before: &Files, after: &Files) -> (Vec<Item>, Vec<String>) {
        let (mut items, mut lost) = (vec![], vec![]);
        let mut paths: Vec<&String> = before.keys().chain(after.keys().filter(|p| !before.contains_key(*p))).collect();
        paths.retain(|p| p.starts_with("Assets/") && before.get(*p) != after.get(*p));
        paths.sort();
        let mut size = 0;
        for p in paths {
            size += before.get(p).map_or(0, |s| s.1) + after.get(p).map_or(0, |s| s.1);
            if size > MOST {
                lost.push(p.clone());
                continue;
            }
            let now = if after.contains_key(p) { std::fs::read(root.join(p)).ok() } else { None };
            let old = match before.get(p) {
                None => None,
                Some((_, len)) => match self.get(root, p, *len) {
                    Some(b) => Some(b),
                    None => {
                        lost.push(p.clone());
                        continue;
                    }
                },
            };
            if old != now {
                items.push(Item { path: p.clone(), before: old, after: now });
            }
        }
        (items, lost)
    }
}

/// "put back X", for showing to the user.
pub fn describe(items: &[Item]) -> Vec<String> {
    let what = |i: &Item| match (&i.before, &i.after) {
        (Some(_), Some(_)) => "put back",
        (Some(_), None) => "bring back",
        _ => "delete",
    };
    items.iter().map(|i| format!("{} {}", what(i), i.path)).collect()
}

fn same(root: &Path, path: &str, want: &Option<Vec<u8>>) -> bool {
    match std::fs::read(root.join(path)) {
        Ok(b) => want.as_ref() == Some(&b),
        Err(e) => want.is_none() && e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Turns every file from `after` into `before`, or none of them.
pub fn restore(root: &Path, items: &[Item]) -> Result<String, String> {
    const NOTHING: &str = "Nothing was changed.";
    let assets = std::fs::canonicalize(root.join("Assets")).map_err(|e| e.to_string())?;
    for i in items {
        if !i.path.starts_with("Assets/") || i.path.split(['/', '\\']).any(|p| p == "..") {
            return Err(format!("{} is outside the Assets folder. {NOTHING}", i.path));
        }
        let near = root.join(&i.path).ancestors().find_map(|p| std::fs::canonicalize(p).ok());
        if !near.is_some_and(|p| p.starts_with(&assets)) {
            return Err(format!("{} leads outside the Assets folder. {NOTHING}", i.path));
        }
        if !same(root, &i.path, &i.after) {
            return Err(format!("{} was changed again since. {NOTHING}", i.path));
        }
    }
    match unity::state(root)? {
        State::Batch(pid) => Err(format!("A windowless Unity (process {pid}) is using this project. {NOTHING} Try again when it is done.")),
        State::Open(_) => {
            let dir = Bridge::new(root).dir.join(format!("restore-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let mut files = vec![];
            for (n, i) in items.iter().enumerate() {
                let copy = |ext: &str, b: &Option<Vec<u8>>| -> Result<String, String> {
                    let Some(b) = b else { return Ok(String::new()) };
                    let p = dir.join(format!("{n}.{ext}"));
                    std::fs::write(&p, b).map_err(|e| e.to_string())?;
                    Ok(p.to_string_lossy().into_owned())
                };
                files.push(json!({"path": i.path, "now": copy("now", &i.after)?, "then": copy("then", &i.before)?}));
            }
            let list = dir.join("list.json");
            std::fs::write(&list, json!({ "files": files }).to_string()).map_err(|e| e.to_string())?;
            let done = game::ask(root, json!({"op": "restore", "target": list}), Duration::from_secs(300), None);
            let _ = std::fs::remove_dir_all(&dir);
            done?;
            Ok("Unity is open and has loaded them.".into())
        }
        State::Closed => {
            for (n, i) in items.iter().enumerate() {
                if let Err(e) = put(root, i, &i.before) {
                    // Back to how it was, so that it is all or nothing.
                    for i in &items[..=n] {
                        let _ = put(root, i, &i.after);
                    }
                    return Err(format!("cannot restore {}: {e}. {NOTHING}", i.path));
                }
            }
            tidy(root, items);
            Ok("The project is not open in Unity; the files were written directly.".into())
        }
    }
}

fn put(root: &Path, item: &Item, to: &Option<Vec<u8>>) -> std::io::Result<()> {
    let file = root.join(&item.path);
    let Some(bytes) = to else {
        return match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    };
    let folder = file.parent().unwrap_or(root);
    std::fs::create_dir_all(folder)?;
    let temp: PathBuf = folder.join(format!(".{}.csunitymcp.tmp", file.file_name().unwrap_or_default().to_string_lossy()));
    std::fs::write(&temp, bytes)?;
    let mut done = std::fs::rename(&temp, &file);
    // Other programs, such as virus scanners, hold files briefly.
    for _ in 0..20 {
        if done.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        done = std::fs::rename(&temp, &file);
    }
    if done.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    done
}

/// Folders and .meta files that only belonged to deleted files.
fn tidy(root: &Path, items: &[Item]) {
    let mut gone: Vec<&str> = items.iter().filter(|i| i.before.is_none()).map(|i| i.path.as_str()).collect();
    gone.sort_by_key(|p| std::cmp::Reverse(p.len()));
    for p in gone {
        match p.strip_suffix(".meta") {
            // Fails for a folder that still holds something, as it should.
            Some(owner) => drop(std::fs::remove_dir(root.join(owner))),
            None => drop(std::fs::remove_file(root.join(format!("{p}.meta")))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::files;

    #[test]
    fn files_come_back_from_git_and_from_copies() {
        let root = std::env::temp_dir().join(format!("csunitymcp-undo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("sub");
        let write = |p: &str, b: &str| {
            let f = project.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b).unwrap();
        };
        write("Assets/ก clean.txt", "one\ntwo\n");
        write("Assets/crlf.txt", "one\r\ntwo\r\n");
        write("Assets/dirty.txt", "old\n");
        write("Assets/gone.txt", "gone\n");
        for a in [&["init", "-q"][..], &["config", "core.autocrlf", "true"], &["config", "user.email", "t@t"], &["config", "user.name", "t"], &["add", "."], &["commit", "-q", "-m", "x"]] {
            assert!(git(&root, a).is_some(), "{a:?}");
        }
        write("Assets/dirty.txt", "not committed\n");
        write("Assets/new.txt", "untracked\n");
        let before = files(&project);
        let read = || files(&project).keys().map(|p| (p.clone(), std::fs::read(project.join(p)).unwrap())).collect::<HashMap<_, _>>();
        let was = read();
        let kept = Kept::take(&project, &before);
        for p in ["Assets/ก clean.txt", "Assets/crlf.txt", "Assets/dirty.txt", "Assets/new.txt", "Assets/Made/x.txt", "Assets/Made.meta"] {
            write(p, "changed by code");
        }
        std::fs::remove_file(project.join("Assets/gone.txt")).unwrap();
        let (items, lost) = kept.compare(&project, &before, &files(&project));
        assert_eq!((items.len(), lost.len()), (7, 0));
        write("Assets/new.txt", "changed by the user");
        assert!(restore(&project, &items).unwrap_err().contains("changed again"));
        write("Assets/new.txt", "changed by code");
        restore(&project, &items).unwrap();
        assert_eq!(read(), was);
        assert!(!project.join("Assets/Made").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
