//! In-memory index of a Unity project: which assets exist, which objects they
//! hold and what they point at. Built once, then refreshed file by file.

use crate::yaml::{self, Section};
use memchr::memmem;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub type Guid = u128;

pub fn parse_guid(s: &[u8]) -> Option<Guid> {
    let s = s.get(..32)?;
    u128::from_str_radix(std::str::from_utf8(s).ok()?, 16).ok()
}

/// Unity's own resources use GUIDs of this shape instead of a file.
pub fn is_builtin(g: Guid) -> bool {
    matches!(g, 0x0000000000000000e000000000000000 | 0x0000000000000000f000000000000000)
        || g == 0x0000000000000000d000000000000000
}

/// What a reference is for; decides how a broken one is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Field,
    Script,
    /// `m_SourcePrefab` of a prefab instance.
    Source,
    /// Object an override applies to.
    Override,
    /// Bookkeeping link from a placed object to its original.
    Origin,
}

#[derive(Debug, Clone)]
pub struct Link {
    /// Section holding the reference, 0 when the file has no sections.
    pub from: i64,
    /// 0 for a reference inside the same file.
    pub guid: Guid,
    pub id: i64,
    pub at: u32,
    pub role: Role,
}

#[derive(Debug, Clone)]
pub struct Obj {
    pub id: i64,
    pub class: u32,
    pub stripped: bool,
    pub kind: Box<str>,
    /// Name of a GameObject, or the name a prefab instance is given.
    pub name: Option<Box<str>>,
    pub owner: i64,
    pub script: Option<(Guid, i64)>,
}

#[derive(Debug, Clone, Default)]
pub struct FileRec {
    pub stamp: Option<(SystemTime, u64)>,
    pub guid: Guid,
    pub meta_stamp: Option<(SystemTime, u64)>,
    pub objs: Vec<Obj>,
    pub links: Vec<Link>,
    /// Set when the contents could not be read.
    pub problem: Option<String>,
    /// Class names seen next to scripts: (guid, file id, "Assembly::Name.Space.Class").
    pub idents: Vec<(Guid, i64, Box<str>)>,
}

#[derive(Debug, Default)]
pub struct Index {
    pub root: PathBuf,
    /// Keyed by path relative to the project, with forward slashes.
    pub files: HashMap<String, FileRec>,
    pub by_guid: HashMap<Guid, String>,
    /// Assets of packages that ship with the installed editor.
    pub editor_assets: HashMap<Guid, String>,
    /// Packages the project uses whose files are not read.
    pub unread_packages: Vec<String>,
    pub idents: HashMap<(Guid, i64), Box<str>>,
    /// Target guid -> files that refer to it.
    pub users: HashMap<Guid, Vec<String>>,
    /// Assemblies defined inside the project.
    pub assemblies: HashSet<String>,
}

const SCANNED: &[&str] = &[
    "prefab", "unity", "asset", "mat", "anim", "controller", "overridecontroller", "playable", "mask",
    "spriteatlas", "spriteatlasv2", "preset", "physicmaterial", "physicsmaterial", "physicsmaterial2d",
    "lighting", "terrainlayer", "rendertexture", "signal", "guiskin", "fontsettings", "flare", "cubemap",
    "brush", "mixer", "giparams", "scenetemplate",
];
/// Not Unity YAML, but may name other assets by GUID.
const LOOSE: &[&str] = &["asmdef", "asmref", "shadergraph", "shadersubgraph", "vfx", "uxml", "uss", "tss", "inputactions"];

pub fn extension(path: &str) -> String {
    path.rsplit('/').next().and_then(|n| n.rsplit_once('.')).map_or(String::new(), |(_, e)| e.to_ascii_lowercase())
}

pub fn is_scanned(path: &str) -> bool {
    SCANNED.contains(&extension(path).as_str())
}

fn stamp(m: &std::fs::Metadata) -> Option<(SystemTime, u64)> {
    Some((m.modified().ok()?, m.len()))
}

/// Unity ignores hidden entries, names ending in `~` and `cvs` folders.
fn ignored(name: &str) -> bool {
    name.starts_with('.') || name.ends_with('~') || name.eq_ignore_ascii_case("cvs") || name.ends_with(".tmp")
}

type Listing = Vec<(String, Option<(SystemTime, u64)>)>;

fn list(root: &Path, rel: &str) -> Listing {
    let Ok(dir) = std::fs::read_dir(root.join(rel)) else { return vec![] };
    let mut files = vec![];
    let mut dirs = vec![];
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if ignored(&name) {
            continue;
        }
        let path = format!("{rel}/{name}");
        let Ok(kind) = e.file_type() else { continue };
        let is_dir = kind.is_dir() || (kind.is_symlink() && root.join(&path).is_dir());
        if is_dir {
            dirs.push(path);
        } else {
            files.push((path, e.metadata().ok().as_ref().and_then(stamp)));
        }
    }
    files.par_extend(dirs.into_par_iter().flat_map_iter(|d| {
        // A folder is an asset too: it has a .meta and can be referenced.
        let mut inner = list(root, &d);
        inner.push((d, None));
        inner
    }));
    files
}

/// Time and size of every file that belongs to the project itself.
pub fn snapshot(root: &Path) -> HashMap<String, (SystemTime, u64)> {
    ["Assets", "Packages", "ProjectSettings"]
        .iter()
        .flat_map(|d| list(root, d))
        .filter_map(|(p, s)| Some((p, s?)))
        .collect()
}

fn read_meta(path: &Path) -> (Guid, Vec<Link>) {
    let Ok(b) = std::fs::read(path) else { return (0, vec![]) };
    let guid = memmem::find(&b, b"guid: ").and_then(|i| parse_guid(&b[i + 6..])).unwrap_or(0);
    let mut links = guid_mentions(&b);
    links.retain(|l| l.guid != guid);
    (guid, links)
}

/// Every `guid` in a file that is not split into sections.
fn guid_mentions(b: &[u8]) -> Vec<Link> {
    let mut out: Vec<Link> = vec![];
    let mut seen = HashSet::new();
    for word in [&b"guid"[..], b"GUID"] {
        for i in memmem::find_iter(b, word) {
            // guid: x | GUID:x | guid=x | "guid": "x" | \"guid\":\"x\"
            let rest = &b[i + 4..];
            let skip = rest.iter().take(8).take_while(|c| b"\\\": =&;quot".contains(c)).count();
            if let Some(guid) = parse_guid(&rest[skip..]) {
                if guid != 0 && seen.insert(guid) {
                    out.push(Link { from: 0, guid, id: 0, at: i as u32, role: Role::Field });
                }
            }
        }
    }
    out
}

fn int_at(b: &[u8], at: usize) -> Option<(i64, usize)> {
    let len = b[at..].iter().take_while(|c| **c == b'-' || c.is_ascii_digit()).count();
    Some((std::str::from_utf8(&b[at..at + len]).ok()?.parse().ok()?, at + len))
}

fn field<'a>(body: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let i = memmem::find(body, format!("\n  {key}: ").as_bytes())? + key.len() + 5;
    let end = memchr::memchr2(b'\n', b'\r', &body[i..]).map_or(body.len(), |e| i + e);
    Some(&body[i..end])
}

fn scalar_text(src: &[u8], value: &[u8]) -> Box<str> {
    let start = value.as_ptr() as usize - src.as_ptr() as usize;
    if matches!(value.first(), Some(b'"' | b'\'')) {
        // Quoted text may wrap, so let the real parser read the whole field.
        let line = memchr::memrchr(b'\n', &src[..start]).map_or(0, |i| i + 1);
        let mut end = start + value.len();
        while let Some(n) = memchr::memchr(b'\n', &src[end..]).map(|n| end + n + 1) {
            if !src[n..].starts_with(b"    ") && !src[n..].starts_with(b"\n") && !src[n..].starts_with(b"\r\n") {
                break;
            }
            end = memchr::memchr(b'\n', &src[n..]).map_or(src.len(), |e| n + e);
        }
        if let Ok(yaml::Node::Map(m)) = yaml::parse_range(src, line..end) {
            if let Some(t) = m.first().and_then(|(_, v)| v.text()) {
                return t.into();
            }
        }
    }
    String::from_utf8_lossy(value).trim().into()
}

fn scan_section(src: &[u8], s: &Section, rec: &mut FileRec, seen: &mut HashSet<(Guid, i64, Role)>) {
    let body = &src[s.body.clone()];
    let base = s.body.start;
    seen.clear();
    let mut script = None;
    for i in memmem::find_iter(body, b"{fileID: ") {
        let Some((id, mut p)) = int_at(body, i + 9) else { continue };
        let mut guid = 0;
        if body.get(p) == Some(&b',') {
            p += 1;
            while body.get(p).is_some_and(|c| c.is_ascii_whitespace()) {
                p += 1;
            }
            if body[p..].starts_with(b"guid: ") {
                guid = parse_guid(&body[p + 6..]).unwrap_or(0);
            }
        }
        let before = &body[..i];
        let role = if before.ends_with(b"m_Script: ") {
            Role::Script
        } else if before.ends_with(b"target: ") {
            Role::Override
        } else if before.ends_with(b"m_SourcePrefab: ") {
            Role::Source
        } else if before.ends_with(b"m_CorrespondingSourceObject: ") || before.ends_with(b"m_PrefabParentObject: ") {
            Role::Origin
        } else if s.class == 1001 && before.ends_with(b"- ") {
            // Entries of m_RemovedComponents and m_RemovedGameObjects.
            Role::Override
        } else {
            Role::Field
        };
        if role == Role::Script && script.is_none() {
            script = Some((guid, id));
        }
        if (id == 0 && guid == 0 && role != Role::Script) || !seen.insert((guid, id, role)) {
            continue;
        }
        rec.links.push(Link { from: s.id, guid, id, at: (base + i) as u32, role });
    }
    // Addressables and similar store a bare GUID with no file id.
    for i in memmem::find_iter(body, b"GUID: ") {
        if let Some(guid) = parse_guid(&body[i + 6..]) {
            if guid != 0 && seen.insert((guid, 0, Role::Field)) {
                rec.links.push(Link { from: s.id, guid, id: 0, at: (base + i) as u32, role: Role::Field });
            }
        }
    }
    let kind_end = memchr::memchr(b':', body).unwrap_or(0);
    let name = match s.class {
        1 if !s.stripped => field(body, "m_Name").map(|v| scalar_text(src, v)),
        1001 => memmem::find(body, b"propertyPath: m_Name").and_then(|i| {
            let i = i + memmem::find(&body[i..], b" value: ")? + 8;
            let end = memchr::memchr2(b'\n', b'\r', &body[i..]).map_or(body.len(), |e| i + e);
            Some(scalar_text(src, &body[i..end]))
        }),
        _ => None,
    };
    let owner = field(body, "m_GameObject").and_then(|v| int_at(v, 9.min(v.len()))).map_or(0, |v| v.0);
    if let (Some((g, id)), Some(ident)) = (script, field(body, "m_EditorClassIdentifier")) {
        let ident = String::from_utf8_lossy(ident);
        let ident = ident.trim();
        if g != 0 && !ident.is_empty() && !rec.idents.iter().any(|x| (x.0, x.1) == (g, id)) {
            rec.idents.push((g, id, ident.into()));
        }
    }
    rec.objs.push(Obj {
        id: s.id,
        class: s.class,
        stripped: s.stripped,
        kind: String::from_utf8_lossy(&body[..kind_end]).into(),
        name,
        owner,
        script,
    });
}

fn scan_file(root: &Path, rel: &str, rec: &mut FileRec) {
    rec.objs.clear();
    rec.idents.clear();
    let ext = extension(rel);
    let sections = SCANNED.contains(&ext.as_str());
    if !sections && !LOOSE.contains(&ext.as_str()) {
        return;
    }
    let src = match std::fs::read(root.join(rel)) {
        Ok(b) => b,
        Err(e) => {
            rec.problem = Some(format!("cannot open: {e}"));
            return;
        }
    };
    if !sections {
        rec.links.extend(guid_mentions(&src));
        return;
    }
    if src.is_empty() {
        rec.problem = Some("empty file".into());
        return;
    }
    if !yaml::is_text_asset(&src) {
        rec.problem = Some("not saved as text (binary or an unknown format)".into());
        return;
    }
    match yaml::sections(&src) {
        Err(e) => rec.problem = Some(e.to_string()),
        Ok(list) => {
            let mut seen = HashSet::new();
            for s in &list {
                scan_section(&src, s, rec, &mut seen);
            }
        }
    }
    rec.objs.shrink_to_fit();
    rec.links.shrink_to_fit();
}

fn load(root: &Path, rel: &str, own: Option<(SystemTime, u64)>, meta: Option<(SystemTime, u64)>) -> FileRec {
    let mut rec = FileRec { stamp: own, meta_stamp: meta, ..Default::default() };
    if meta.is_some() {
        (rec.guid, rec.links) = read_meta(&root.join(format!("{rel}.meta")));
    }
    if own.is_some() {
        scan_file(root, rel, &mut rec);
    }
    rec
}

#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    pub reread: usize,
    pub removed: usize,
}

impl Index {
    pub fn new(root: PathBuf) -> Self {
        Index { root, ..Default::default() }
    }

    /// Brings the index in line with the disk, reading only what changed.
    pub fn refresh(&mut self) -> Changes {
        let first = self.files.is_empty();
        let mut all: Listing = ["Assets", "Packages", "ProjectSettings"]
            .par_iter()
            .flat_map_iter(|top| list(&self.root, top))
            .collect();
        let metas: HashMap<String, _> = all
            .extract_if(.., |(p, _)| p.ends_with(".meta"))
            .map(|(p, s)| (p[..p.len() - 5].to_string(), s))
            .collect();
        let present: HashSet<&str> = all.iter().map(|x| x.0.as_str()).collect();
        let gone: Vec<String> = self.files.keys().filter(|p| !present.contains(p.as_str())).cloned().collect();
        let fresh: Vec<(String, FileRec)> = all
            .par_iter()
            .filter_map(|(p, own)| {
                let meta = metas.get(p).copied().flatten();
                let same = self.files.get(p).is_some_and(|r| r.stamp == *own && r.meta_stamp == meta);
                (!same).then(|| (p.clone(), load(&self.root, p, *own, meta)))
            })
            .collect();
        let changes = Changes { reread: fresh.len(), removed: gone.len() };
        for p in &gone {
            self.files.remove(p);
        }
        let packages = first || fresh.iter().any(|f| f.0.starts_with("Packages/") && f.0.ends_with(".json"));
        self.files.extend(fresh);
        if changes != Changes::default() {
            self.derive();
        }
        if packages {
            self.read_editor_packages();
        }
        changes
    }

    fn derive(&mut self) {
        self.by_guid.clear();
        self.users.clear();
        self.idents.clear();
        // Unity's default assemblies are left out: code moved from Assets into a
        // package keeps the old name in saved files, so it proves nothing.
        self.assemblies.clear();
        for (path, f) in &self.files {
            if f.guid != 0 {
                self.by_guid.insert(f.guid, path.clone());
            }
            for (g, id, name) in &f.idents {
                self.idents.entry((*g, *id)).or_insert_with(|| name.clone());
            }
            let mut targets: Vec<Guid> = f.links.iter().map(|l| l.guid).filter(|g| *g != 0 && *g != f.guid).collect();
            targets.sort_unstable();
            targets.dedup();
            for g in targets {
                self.users.entry(g).or_default().push(path.clone());
            }
            if path.ends_with(".asmdef") {
                if let Some(name) = std::fs::read(self.root.join(path)).ok().and_then(|b| {
                    let b = b.strip_prefix(b"\xEF\xBB\xBF").map(<[u8]>::to_vec).unwrap_or(b);
                    let v: serde_json::Value = serde_json::from_slice(&b).ok()?;
                    Some(v.get("name")?.as_str()?.to_string())
                }) {
                    self.assemblies.insert(name);
                }
            }
        }
        for v in self.users.values_mut() {
            v.sort_unstable();
        }
    }

    pub fn unity_version(&self) -> Option<String> {
        let s = std::fs::read_to_string(self.root.join("ProjectSettings/ProjectVersion.txt")).ok()?;
        Some(s.lines().find_map(|l| l.strip_prefix("m_EditorVersion: "))?.trim().to_string())
    }

    pub fn editor_exe(&self) -> Option<PathBuf> {
        let version = self.unity_version()?;
        let hub = PathBuf::from(std::env::var_os("ProgramFiles")?).join("Unity/Hub/Editor");
        let custom = std::env::var_os("CSUNITYMCP_EDITOR").map(PathBuf::from);
        custom.into_iter().chain([hub.join(version).join("Editor/Unity.exe")]).find(|p| p.is_file())
    }

    /// Package names used by the project; those neither embedded in it nor
    /// shipped with the editor are recorded as unread.
    fn read_editor_packages(&mut self) {
        self.editor_assets.clear();
        self.unread_packages.clear();
        let lock = std::fs::read(self.root.join("Packages/packages-lock.json")).unwrap_or_default();
        let lock: serde_json::Value = serde_json::from_slice(&lock).unwrap_or_default();
        let shipped = self
            .editor_exe()
            .and_then(|e| Some(e.parent()?.join("Data/Resources/PackageManager/BuiltInPackages")))
            .unwrap_or_default();
        let Some(deps) = lock.get("dependencies").and_then(|d| d.as_object()) else { return };
        let mut found = vec![];
        for (name, info) in deps {
            if info.get("source").and_then(|s| s.as_str()) == Some("embedded") {
                continue;
            }
            if shipped.join(name).is_dir() { found.push(name.clone()) } else { self.unread_packages.push(name.clone()) }
        }
        self.editor_assets = found
            .par_iter()
            .flat_map_iter(|name| list(&shipped, name))
            .filter(|(p, _)| p.ends_with(".meta"))
            .filter_map(|(p, _)| {
                let b = std::fs::read(shipped.join(&p)).ok()?;
                let g = memmem::find(&b, b"guid: ").and_then(|i| parse_guid(&b[i + 6..]))?;
                Some((g, format!("Packages/{}", &p[..p.len() - 5])))
            })
            .collect();
    }

    pub fn path_of(&self, g: Guid) -> Option<&str> {
        self.by_guid.get(&g).or_else(|| self.editor_assets.get(&g)).map(String::as_str)
    }

    /// Class name of a script, without its assembly.
    pub fn script_name(&self, script: (Guid, i64)) -> Option<String> {
        if let Some(i) = self.idents.get(&script) {
            return Some(i.rsplit("::").next().unwrap_or(i).to_string());
        }
        let file = self.path_of(script.0)?.rsplit('/').next()?;
        file.strip_suffix(".cs").map(str::to_string)
    }
}

pub fn line_of(src: &[u8], at: usize) -> usize {
    1 + memchr::memchr_iter(b'\n', &src[..at.min(src.len())]).count()
}
