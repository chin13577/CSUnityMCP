//! Records what objects of the running game do, frame by frame, and compares
//! two such recordings.

use crate::code;
use crate::game::{self, Answer};
use crate::jobs::Job;
use crate::unity::{data_dir, project_key, Bridge};
use serde_json::json;
use std::collections::HashMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct Plan {
    pub objects: Vec<String>,
    pub values: Vec<String>,
    pub click: Option<String>,
    pub code: Option<String>,
    pub frames: u32,
    pub fps: u32,
    pub seed: Option<i32>,
    pub name: String,
    /// Make a video instead of a table, with this many pixels on its longer side.
    pub video: Option<u32>,
}

/// Encoders of graphics cards, each with its fastest settings, because speed matters
/// more here than small files and fine detail. Unity tries them in this order at the size of the video, and takes its
/// own encoder if none works: ffmpeg also lists those of cards that are not there.
const ENCODERS: [(&str, &str); 3] = [
    ("NVIDIA NVENC", "-c:v h264_nvenc -preset p1 -rc vbr -cq 26 -b:v 0"),
    ("AMD AMF", "-c:v h264_amf -quality speed -rc cqp -qp_i 26 -qp_p 26"),
    ("Intel Quick Sync", "-c:v h264_qsv -preset veryfast -global_quality 26"),
];

/// Tells players which colours Unity has made, see Video.shader.
/// Not with -colorspace and such: ffmpeg would convert every picture then, which takes
/// the processor ten times as long as all the rest.
const COLOURS: &str = "-vf setparams=range=tv:colorspace=bt709:color_primaries=bt709:color_trc=bt709";

/// Only looked for where programs are, never in the current folder.
fn ffmpeg() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CSUNITYMCP_FFMPEG").filter(|p| !p.is_empty()) {
        return Some(p.into());
    }
    std::env::split_paths(&std::env::var_os("PATH")?).filter(|p| p.is_absolute()).map(|p| p.join("ffmpeg.exe")).find(|p| p.is_file())
}

/// One row for each frame.
#[derive(Debug, PartialEq)]
struct Table {
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
}

/// Where a recording is kept. Names are part of a path, so they stay simple.
fn place(root: &Path, name: &str, video: bool) -> Result<PathBuf, String> {
    if name.is_empty() || name.len() > 60 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("\"{name}\" cannot name a recording: use 1 to 60 of a-z, A-Z, 0-9, - and _."));
    }
    // Windows keeps names such as CON for devices; with this in front none is one.
    Ok(data_dir().join("recordings").join(project_key(root)).join(if video { format!("video-{name}.mp4") } else { format!("rec-{name}.csv") }))
}

fn load(root: &Path, name: &str) -> Result<Table, String> {
    let path = place(root, name, false)?;
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text).ok_or(format!("{} is not a recording.", path.display())),
        Err(_) => {
            let mut all: Vec<String> = std::fs::read_dir(path.parent().unwrap()).into_iter().flatten().flatten()
                .filter_map(|f| Some(f.file_name().to_str()?.strip_prefix("rec-")?.strip_suffix(".csv")?.to_string())).collect();
            all.sort();
            Err(format!("There is no recording named {name}. {}", if all.is_empty() { "None was made in this project yet.".into() } else { format!("There are: {}", all.join(", ")) }))
        }
    }
}

fn parse(text: &str) -> Option<Table> {
    let mut rows = vec![];
    let (mut row, mut cell, mut quoted) = (vec![], String::new(), false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => cell.extend(chars.next()),
            '"' => quoted = !quoted,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    let columns = if rows.is_empty() { return None } else { rows.remove(0) };
    (columns.first()? == "frame" && rows.iter().all(|r| r.len() == columns.len())).then_some(Table { columns, rows })
}

/// How far two cells are apart: 0 when alike, None when they are not numbers.
fn apart(a: &str, b: &str) -> Option<f64> {
    if a == b {
        return Some(0.0);
    }
    let numbers = |s: &str| s.split(' ').map(|n| n.parse::<f64>().ok().filter(|n| n.is_finite())).collect::<Option<Vec<_>>>();
    let (a, b) = (numbers(a)?, numbers(b)?);
    (a.len() == b.len()).then(|| a.iter().zip(&b).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max))
}

fn shown(cell: &str) -> String {
    match cell {
        "" => "nothing".into(),
        c if c.chars().count() > 60 => c.chars().take(60).collect::<String>() + "...",
        c => c.into(),
    }
}

/// When a column takes which value, such as "0 Idle, 12 Attack".
fn course(t: &Table, column: usize) -> String {
    let mut out = vec![];
    let mut last = None;
    for (i, r) in t.rows.iter().enumerate() {
        if last != Some(&r[column]) {
            last = Some(&r[column]);
            out.push(format!("{i} {}", shown(&r[column])));
        }
    }
    let more = out.len().saturating_sub(12);
    out.truncate(12);
    out.join(", ") + &if more > 0 { format!(", ... {more} more") } else { String::new() }
}

fn is_state(column: &str) -> bool {
    column.rsplit('.').next().is_some_and(|c| c.strip_prefix("state").is_some_and(|n| n.chars().all(|c| c.is_ascii_digit())))
}

fn compare(old: &str, a: &Table, new: &str, b: &Table, tolerance: f64) -> String {
    struct Differs {
        first: usize,
        count: usize,
        most: Option<(f64, usize)>,
        column: String,
        at: (usize, usize),
    }
    let frames = a.rows.len().min(b.rows.len());
    let there: HashMap<&str, usize> = b.columns.iter().enumerate().map(|(i, c)| (c.as_str(), i)).collect();
    let mut found = vec![];
    let mut same = 0;
    for (i, column) in a.columns.iter().enumerate().skip(1) {
        let Some(&k) = there.get(column.as_str()) else { continue };
        let mut d: Option<Differs> = None;
        for f in 0..frames {
            let far = apart(&a.rows[f][i], &b.rows[f][k]);
            if far.is_some_and(|x| x <= tolerance) {
                continue;
            }
            let d = d.get_or_insert(Differs { first: f, count: 0, most: None, column: column.clone(), at: (i, k) });
            d.count += 1;
            if let Some(x) = far && d.most.is_none_or(|(m, _)| x > m) {
                d.most = Some((x, f));
            }
        }
        match d {
            Some(d) => found.push(d),
            None => same += 1,
        }
    }
    found.sort_by_key(|d| d.first);
    let all = found.len() + same;
    // Frame 0 comes before anything was set off. What differs only there, such as
    // how far an idle animation was, did not matter for the rest.
    let (start, found): (Vec<Differs>, Vec<Differs>) = found.into_iter().partition(|d| d.first == 0 && d.count == 1 && frames > 1);
    let after = if start.is_empty() { "" } else { " after frame 0" };
    let mut out = String::new();
    let _ = match found.first() {
        None => writeln!(out, "Compared with {old}: ALIKE{after} in all {frames} frames that both have, {all} columns, numbers within {tolerance}."),
        Some(d) => writeln!(out, "Compared with {old}: DIFFERENT from frame {} on. {} of {all} columns differ somewhere in {frames} frames, numbers by more than {tolerance}.", d.first, found.len()),
    };
    if found.first().is_some_and(|d| d.first == 0) {
        out.push_str("  They differ from the very first frame, so the two runs did not begin in the same state. Later differences may only come from that. To avoid it, let code load the scene anew and call Record() when it is there.\n");
    }
    if !start.is_empty() {
        let list = start.iter().map(|d| format!("{} ({old} {}, {new} {})", d.column, shown(&a.rows[0][d.at.0]), shown(&b.rows[0][d.at.1]))).collect::<Vec<_>>();
        let _ = writeln!(out, "  Only frame 0, the moment before, differs in {}", list.join(", "));
    }
    for d in found.iter().take(25) {
        let (x, y) = (&a.rows[d.first][d.at.0], &b.rows[d.first][d.at.1]);
        let most = d.most.map_or(String::new(), |(m, f)| format!("; most in frame {f}, by {m:.4}"));
        let _ = writeln!(out, "  {}: from frame {}, in {} frames{most}. There: {old} {}, {new} {}", d.column, d.first, d.count, shown(x), shown(y));
        if is_state(&d.column) {
            let _ = writeln!(out, "    {old}: {}\n    {new}: {}", course(a, d.at.0), course(b, d.at.1));
        }
    }
    if found.len() > 25 {
        let _ = writeln!(out, "  ... {} more columns", found.len() - 25);
    }
    if a.rows.len() != b.rows.len() {
        let _ = writeln!(out, "NOT EQUALLY LONG: {old} has {} frames, {new} {}.", a.rows.len(), b.rows.len());
    }
    for (name, one, other) in [(old, a, b), (new, b, a)] {
        let only: Vec<&str> = one.columns.iter().filter(|c| !other.columns.contains(c)).map(String::as_str).collect();
        if !only.is_empty() {
            let _ = writeln!(out, "ONLY IN {name}, so not compared: {}", only.join(", "));
        }
    }
    out
}

pub fn compare_saved(root: &Path, old: &str, new: &str, tolerance: f64) -> Result<String, String> {
    Ok(compare(old, &load(root, old)?, new, &load(root, new)?, tolerance))
}

/// Where each object began and ended, and its animation states.
fn overview(t: &Table) -> String {
    let mut out = String::new();
    for (i, c) in t.columns.iter().enumerate().skip(2) {
        // Objects that come later or go earlier have no values in between.
        let there: Vec<(usize, &String)> = t.rows.iter().map(|r| &r[i]).enumerate().filter(|(_, v)| !v.is_empty()).collect();
        let (Some((from, first)), Some((to, last))) = (there.first(), there.last()) else { continue };
        if is_state(c) || there.iter().any(|(_, v)| apart(v, first).is_none()) {
            if t.rows.iter().any(|r| r[i] != t.rows[0][i]) {
                let _ = writeln!(out, "  {c}: {}", course(t, i));
            }
        } else if there.iter().any(|(_, v)| v != first) {
            let when = if there.len() == t.rows.len() { String::new() } else { format!(", frames {from} to {to}") };
            let back = if first == last { ", with others in between" } else { "" };
            let _ = writeln!(out, "  {c}: {} to {}{back}{when}", shown(first), shown(last));
        }
    }
    let lines: Vec<&str> = out.lines().collect();
    match lines.len() {
        0 => "  Nothing changed in any of these frames.\n".into(),
        n if n > 40 => format!("{}\n  ... {} more columns that change\n", lines[..40].join("\n"), n - 40),
        _ => out,
    }
}

pub fn run(job: &Job, root: &Path, editor: Option<PathBuf>, plan: Plan, against: Option<(String, f64)>) -> Result<String, String> {
    let kept = place(root, &plan.name, plan.video.is_some())?;
    // Told now, not after a long recording.
    let old = against.map(|(name, tolerance)| load(root, &name).map(|t| (name, t, tolerance))).transpose()?;
    let ready = match &plan.code {
        Some(c) => {
            let editor = editor.ok_or(code::NO_EDITOR)?;
            match code::prepare(job, root, &editor, c, false)? {
                Some(r) => Some(r),
                None => return Ok("Cancelled before anything was recorded.".into()),
            }
        }
        None => None,
    };
    let bridge = Bridge::new(root);
    let cancel = bridge.dir.join("record-cancel");
    let _ = std::fs::remove_file(&cancel);
    let made = bridge.dir.join(if plan.video.is_some() { "recording.mp4" } else { "recording.csv" });
    let _ = std::fs::remove_file(&made);
    // The game may be far slower than the steps its time goes on by.
    let waits = plan.code.as_deref().is_some_and(code::calls_record);
    let seconds = (u64::from(plan.frames / plan.fps) * 6 + if waits { 150 } else { 30 }).min(600);
    let video = plan.video.map(|longest| json!({
        "path": made, "program": ffmpeg().unwrap_or_default(), "longest": longest,
        "names": ENCODERS.map(|e| e.0), "options": ENCODERS.map(|e| format!("{COLOURS} {}", e.1)),
    }));
    let spec = json!({
        "video": video.unwrap_or_else(|| json!({})),
        "objects": plan.objects, "values": plan.values, "click": plan.click.clone().unwrap_or_default(),
        "file": ready.as_ref().map(|r| r.dll.to_string_lossy().into_owned()).unwrap_or_default(),
        "cancel": cancel, "frames": plan.frames, "fps": plan.fps, "seed": plan.seed.unwrap_or(0), "seeded": plan.seed.is_some(), "waits": waits, "seconds": seconds,
    });
    let from = game::last_log(root);
    job.note(if plan.video.is_some() { "making a video of the game" } else { "recording the game" });
    let told = std::cell::Cell::new(false);
    let tell = || {
        if job.cancelled() && !told.replace(true) {
            let _ = std::fs::write(&cancel, "");
        }
        false
    };
    let answer = game::ask_until(root, json!({"op": "record", "video": plan.video.is_some(), "text": spec.to_string()}), Duration::from_secs(seconds + 60), &tell);
    let _ = std::fs::remove_file(&cancel);
    if answer.is_err() {
        let _ = std::fs::remove_file(&made);
    }
    let a: Answer = answer.map_err(|e| format!("{}\n{}", e.replace("the same call with ask_user uses it", "ui_action with ask_user=true uses it, and this call works after that"), game::messages(root, from)))?;
    std::fs::create_dir_all(kept.parent().unwrap()).map_err(|e| format!("cannot keep the recording: {e}"))?;
    let (new, mut out) = if plan.video.is_some() {
        let size = std::fs::metadata(&made).map_err(|e| format!("Unity made no video: {e}"))?.len();
        std::fs::rename(&made, &kept).map_err(|e| format!("The video is there, but cannot take the place of {}, which may be open in another program: {e}. Until the next recording it is at {}.", kept.display(), made.display()))?;
        (None, format!("Video of {:.2} s of game time, {} frames, {} per second, {:.2} MB: {}\n", f64::from(a.width) / f64::from(plan.fps), a.width, plan.fps, size as f64 / 1e6, kept.display()))
    } else {
        let text = std::fs::read_to_string(&made).map_err(|e| format!("cannot read the recording: {e}"))?;
        let new = parse(&text).ok_or("Unity wrote a recording that cannot be read.")?;
        std::fs::write(&kept, &text).map_err(|e| format!("cannot keep the recording: {e}"))?;
        let out = format!("Recorded {} frames, {} per second of game time, as {}: {}\n", new.rows.len(), plan.fps, plan.name, kept.display());
        (Some(new), out)
    };
    for n in &a.notes {
        let _ = writeln!(out, "{n}");
    }
    if plan.code.is_some() {
        if a.how.is_empty() {
            out.push_str("The code had not ended yet when the recording was over.\n");
        } else {
            out.push_str(&code::outcome(&a, if told.get() { "because the job was cancelled" } else { "when the recording was over" }));
        }
    }
    let _ = match (&new, &old) {
        (Some(new), Some((name, t, tolerance))) => write!(out, "{}", compare(name, t, &plan.name, new, *tolerance)),
        (Some(new), None) => write!(out, "What changed, by frame:\n{}", overview(new)),
        (None, _) => Ok(()),
    };
    out.push_str(&game::messages(root, from));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: &[&str]) -> Table {
        parse(&(rows.join("\n") + "\n")).unwrap()
    }

    #[test]
    fn tables_are_read_back_as_written() {
        let t = table(&["frame,time,\"A,b.say\"", "0,0,\"he said \"\"no\"\",\nthen left\"", "1,0.1,"]);
        assert_eq!(t.columns, ["frame", "time", "A,b.say"]);
        assert_eq!(t.rows, [["0", "0", "he said \"no\",\nthen left"], ["1", "0.1", ""]]);
        assert!(parse("").is_none() && parse("x,y\n1,2\n").is_none() && parse("frame,y\n1\n").is_none());
    }

    #[test]
    fn the_first_frame_that_differs_is_told() {
        let a = table(&["frame,time,H.x,H.state,H.at", "0,0,1,Idle,1 2", "1,0.1,2,Idle,1 2", "2,0.2,3,Hit,1 2"]);
        let b = table(&["frame,time,H.x,H.state,H.new", "0,0,1.0004,Idle,0", "1,0.1,2.5,Hit,0", "2,0.2,3,Hit,0", "3,0.3,3,Hit,0"]);
        assert!(compare("old", &a, "new", &a, 0.001).contains("ALIKE in all 3 frames"));
        let t = compare("old", &a, "new", &b, 0.001);
        assert!(t.contains("DIFFERENT from frame 1 on. 2 of 3 columns"), "{t}");
        assert!(t.contains("H.x: from frame 1, in 1 frames; most in frame 1, by 0.5000. There: old 2, new 2.5"), "{t}");
        assert!(t.contains("old: 0 Idle, 2 Hit\n    new: 0 Idle, 1 Hit"), "{t}");
        assert!(t.contains("old has 3 frames, new 4") && t.contains("ONLY IN old, so not compared: H.at\n") && t.contains("ONLY IN new, so not compared: H.new\n"), "{t}");
    }

    #[test]
    fn a_difference_in_frame_0_alone_is_told_apart() {
        let a = table(&["frame,time,H.stateTime,H.x", "0,0,6.1,1", "1,0.1,0,2", "2,0.2,0.1,3"]);
        let b = table(&["frame,time,H.stateTime,H.x", "0,0,4.3,1", "1,0.1,0,2", "2,0.2,0.1,3"]);
        let t = compare("old", &a, "new", &b, 0.001);
        assert!(t.contains("ALIKE after frame 0 in all 3 frames that both have, 3 columns") && t.contains("Only frame 0, the moment before, differs in H.stateTime (old 6.1, new 4.3)"), "{t}");
        let t = overview(&table(&["frame,time,A.x,A.state,A.same,A.active,A.y", "0,0,,,5,,0", "1,0.1,1,Fly,5,1,4", "2,0.2,2,Fly,5,1,2", "3,0.3,,,5,gone,0"]));
        assert_eq!(t, "  A.x: 1 to 2, frames 1 to 2\n  A.state: 0 nothing, 1 Fly, 3 nothing\n  A.active: 0 nothing, 1 1, 3 gone\n  A.y: 0 to 0, with others in between\n");
    }

    #[test]
    fn cells_are_compared_as_numbers_where_they_are_some() {
        assert_eq!(apart("1 2 3", "1 2 3.5"), Some(0.5));
        assert_eq!(apart("Idle", "Idle"), Some(0.0));
        assert!(apart("Idle", "Hit").is_none() && apart("1", "").is_none() && apart("1 2", "1").is_none() && apart("NaN", "1").is_none());
        assert_eq!(apart("NaN", "NaN"), Some(0.0));
        let (a, b) = (table(&["frame,time,H.x", "0,0,1", "1,0.1,2"]), table(&["frame,time,H.x", "0,0,3", "1,0.1,4"]));
        assert!(compare("old", &a, "new", &b, 0.001).contains("did not begin in the same state"));
        assert!(is_state("Hero#2.state") && is_state("Hero.state1") && !is_state("Hero.stateTime") && !is_state("Hero.x"));
    }

    #[test]
    fn names_stay_inside_the_folder() {
        assert!(place(Path::new("C:/g"), "before-1", false).unwrap().ends_with("rec-before-1.csv") && place(Path::new("C:/g"), "before-1", true).unwrap().ends_with("video-before-1.mp4"));
        assert!(["", "../x", "a/b", "a.b", "C:x", "ก"].iter().all(|n| place(Path::new("C:/g"), n, true).is_err()));
    }
}
