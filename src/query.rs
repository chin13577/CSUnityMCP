//! Answers questions about assets as short plain text.

use crate::index::{extension, is_builtin, is_scanned, line_of, parse_guid, Guid, Index, Link, Role};
use crate::scene::{Loaded, Loader, Object};
use crate::yaml::{self, Node};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

type Answer = Result<String, String>;

/// Fields that only matter to Unity's own bookkeeping.
pub const HIDDEN: &[&str] = &[
    "m_ObjectHideFlags", "m_CorrespondingSourceObject", "m_PrefabInstance", "m_PrefabAsset", "m_GameObject",
    "m_EditorHideFlags", "m_EditorClassIdentifier", "serializedVersion", "m_Script", "m_PrefabParentObject",
    "m_PrefabInternal", "m_Component", "m_Children", "m_Father",
];
const COMMON: &[&str] = &["Transform", "RectTransform", "CanvasRenderer"];

pub struct Page {
    pub offset: usize,
    pub limit: usize,
}

impl Page {
    fn more(&self, total: usize, out: &mut String) {
        let end = self.offset.saturating_add(self.limit);
        if end < total {
            let _ = writeln!(out, "... {} more; continue with offset={end}", total - end);
        }
    }
}

/// Like `resolve`, but a bare name prefers files that hold readable values.
pub fn resolve_readable(index: &Index, text: &str) -> Answer {
    ["", ".prefab", ".unity", ".asset", ".mat"]
        .iter()
        .find_map(|e| resolve(index, &format!("{}{e}", text.trim())).ok())
        .map_or_else(|| resolve(index, text), Ok)
}

/// Finds one asset from a path, a file name or a GUID.
pub fn resolve(index: &Index, text: &str) -> Answer {
    let t = text.trim().replace('\\', "/");
    let t = t.trim_start_matches("./").trim_end_matches('/');
    for p in [t.to_string(), format!("Assets/{t}")] {
        if index.files.contains_key(&p) {
            return Ok(p);
        }
    }
    if t.len() == 32 {
        if let Some(p) = parse_guid(t.as_bytes()).and_then(|g| index.path_of(g)) {
            return Ok(p.to_string());
        }
    }
    let low = t.to_lowercase();
    let root = index.root.to_string_lossy().replace('\\', "/").to_lowercase();
    let low = low.strip_prefix(&format!("{root}/")).unwrap_or(&low).to_string();
    let mut found: Vec<&String> = index
        .files
        .keys()
        .filter(|p| {
            let p = p.to_lowercase();
            p == low || p.ends_with(&format!("/{low}")) || p.rsplit_once('.').is_some_and(|(s, _)| s.ends_with(&format!("/{low}")))
        })
        .collect();
    found.sort();
    match found.len() {
        1 => Ok(found[0].clone()),
        0 => {
            let mut near: Vec<&String> = index.files.keys().filter(|p| p.to_lowercase().contains(&low)).collect();
            near.sort_by_key(|p| p.len());
            let hint = near.iter().take(5).map(|s| s.as_str()).collect::<Vec<_>>().join("\n  ");
            Err(if hint.is_empty() { format!("No asset matches \"{text}\".") } else { format!("No asset is called \"{text}\". Close matches:\n  {hint}") })
        }
        n => Err(format!(
            "\"{text}\" matches {n} assets. Give the full path of one:\n  {}",
            found.iter().take(10).map(|s| s.as_str()).collect::<Vec<_>>().join("\n  ")
        )),
    }
}

pub fn holds_objects(path: &str) -> bool {
    matches!(extension(path).as_str(), "prefab" | "unity")
}

pub fn type_name(index: &Index, o: &Object) -> String {
    if o.class != 114 {
        return o.kind.clone();
    }
    let script = o.data.get("m_Script").and_then(Node::as_ref);
    let ident = o.data.str("m_EditorClassIdentifier").filter(|s| !s.is_empty());
    let named = ident.map(|i| i.rsplit("::").next().unwrap_or(i).to_string());
    match script {
        Some(r) if r.file_id != 0 => {
            let guid = r.guid.and_then(|g| parse_guid(g.as_bytes())).unwrap_or(0);
            let known = index.path_of(guid).is_some();
            match named.or_else(|| index.script_name((guid, r.file_id))) {
                Some(n) if known || !in_project(index, ident) => n.rsplit('.').next().unwrap_or(&n).to_string(),
                Some(n) => format!("{} (script missing)", n.rsplit('.').next().unwrap_or(&n)),
                None => format!("unknown script {}", r.guid.unwrap_or("?")),
            }
        }
        _ => "script missing".into(),
    }
}

/// Whether a class identifier names an assembly built from this project's code.
fn in_project(index: &Index, ident: Option<&str>) -> bool {
    ident.and_then(|i| i.split_once("::")).is_some_and(|(a, _)| index.assemblies.contains(a))
}

fn off(o: &Object, key: &str) -> &'static str {
    if o.data.str(key) == Some("0") { " (off)" } else { "" }
}

fn notes(l: &Loaded, out: &mut String) {
    if l.notes.is_empty() {
        return;
    }
    let _ = writeln!(out, "Not fully merged:");
    for n in l.notes.iter().take(8) {
        let _ = writeln!(out, "- {n}");
    }
    if l.notes.len() > 8 {
        let _ = writeln!(out, "- {} more like these", l.notes.len() - 8);
    }
}

pub fn outline(index: &Index, asset: &str, under: Option<&str>, depth: usize, page: &Page) -> Answer {
    let path = resolve_readable(index, asset)?;
    if !holds_objects(&path) {
        return Err(format!("{path} is not a prefab or scene. Use component_values to read its contents."));
    }
    let l = Loader::new(index).load(&path)?;
    let starts = match under {
        Some(u) => vec![pick(&l, u)?],
        None => l.roots.clone(),
    };
    // (object, indent)
    let mut rows: Vec<(i64, usize)> = vec![];
    let mut todo: Vec<(i64, usize)> = starts.iter().rev().map(|r| (*r, 0)).collect();
    while let Some((id, d)) = todo.pop() {
        rows.push((id, d));
        if d < depth {
            todo.extend(l.children.get(&id).into_iter().flatten().rev().map(|c| (*c, d + 1)));
        }
    }
    let total = l.objects.iter().filter(|o| o.class == 1).count();
    let mut out = format!("{path}: {total} objects");
    if let Some(v) = &l.variant_of {
        let _ = write!(out, ", variant of {v}");
    }
    out.push_str("\n(Transform, RectTransform and CanvasRenderer are not listed)\n");
    let parents: HashMap<i64, i64> = l.children.iter().flat_map(|(p, c)| c.iter().map(|c| (*c, *p))).collect();
    for (id, d) in rows.iter().skip(page.offset).take(page.limit) {
        let Some(o) = l.object(*id) else { continue };
        let comps: Vec<String> = l
            .comps(*id)
            .filter(|c| !COMMON.contains(&c.kind.as_str()))
            .map(|c| format!("{}{}", type_name(index, c), off(c, "m_Enabled")))
            .collect();
        let _ = write!(out, "{}{}{}", "  ".repeat(*d), l.name(*id), off(o, "m_IsActive"));
        if !comps.is_empty() {
            let _ = write!(out, " [{}]", comps.join(", "));
        }
        let above = parents.get(id).and_then(|p| l.object(*p)).and_then(|p| p.from.clone());
        if let Some(f) = o.from.as_ref().filter(|f| above.as_ref() != Some(f)) {
            if l.variant_of.as_deref() != Some(f) {
                let _ = write!(out, " <{f}>");
            }
        }
        let hidden = l.children.get(id).map_or(0, Vec::len);
        if *d == depth && hidden > 0 {
            let _ = write!(out, " +{hidden} children");
        }
        out.push('\n');
    }
    page.more(rows.len(), &mut out);
    notes(&l, &mut out);
    Ok(out)
}

/// Picks an object by `&id`, by path, or by name.
pub fn pick(l: &Loaded, text: &str) -> Result<i64, String> {
    if let Some(id) = text.strip_prefix('&').and_then(|t| t.parse().ok()) {
        let o = l.object(id).ok_or(format!("No object has id {text} in {}", l.path))?;
        return Ok(if o.class == 1 || o.data.local_id("m_GameObject") == 0 { id } else { o.data.local_id("m_GameObject") });
    }
    let paths = l.paths();
    let want = text.trim_matches('/');
    let end = format!("/{want}");
    let mut hits: Vec<(i64, &String)> = paths.iter().filter(|(_, p)| *p == want).map(|(i, p)| (*i, p)).collect();
    if hits.is_empty() {
        hits = paths.iter().filter(|(_, p)| p.ends_with(&end)).map(|(i, p)| (*i, p)).collect();
    }
    if hits.is_empty() {
        let low = end.to_lowercase();
        hits = paths.iter().filter(|(_, p)| format!("/{}", p.to_lowercase()).ends_with(&low)).map(|(i, p)| (*i, p)).collect();
    }
    hits.sort_by(|a, b| a.1.cmp(b.1).then(a.0.cmp(&b.0)));
    match hits.len() {
        1 => Ok(hits[0].0),
        0 => Err(format!("No object called \"{text}\" in {}. Use asset_outline to see its objects.", l.path)),
        n => Err(format!(
            "\"{text}\" matches {n} objects in {}. Use one of these ids:\n{}",
            l.path,
            hits.iter().take(12).map(|(i, p)| format!("  &{i}  {p}")).collect::<Vec<_>>().join("\n")
        )),
    }
}

struct Printer<'a> {
    index: &'a Index,
    l: &'a Loaded,
    paths: HashMap<i64, String>,
    items: usize,
    sprites: HashMap<String, HashMap<i64, String>>,
}

impl Printer<'_> {
    fn target(&mut self, id: i64, guid: Option<&str>) -> String {
        let Some(guid) = guid else {
            if id == 0 {
                return "none".into();
            }
            return match self.l.object(id) {
                None => format!("BROKEN: no object with id {id} in this file"),
                Some(o) => {
                    let go = if o.class == 1 { id } else { o.data.local_id("m_GameObject") };
                    let place = self.paths.get(&go).cloned().unwrap_or_default();
                    match (o.class, place.is_empty()) {
                        (1, _) => format!("-> {place}"),
                        (_, false) => format!("-> {place} ({})", type_name(self.index, o)),
                        _ => format!("-> {} \"{}\"", type_name(self.index, o), o.data.str("m_Name").unwrap_or("")),
                    }
                }
            };
        };
        let g = parse_guid(guid.as_bytes()).unwrap_or(0);
        if is_builtin(g) {
            return format!("-> Unity built-in resource {id}");
        }
        let Some(path) = self.index.path_of(g).map(str::to_string) else {
            return format!("NOT FOUND: {guid} (deleted, or in a package this tool does not read)");
        };
        let part = self.part_name(&path, id);
        format!("-> {path}{}", part.map(|p| format!(" : {p}")).unwrap_or_default())
    }

    /// Name of a sprite or other part inside an imported file.
    fn part_name(&mut self, path: &str, id: i64) -> Option<String> {
        if is_scanned(path) || path.ends_with(".cs") {
            return None;
        }
        let root = &self.index.root;
        let names = self.sprites.entry(path.to_string()).or_insert_with(|| {
            let mut out = HashMap::new();
            let Ok(b) = std::fs::read(root.join(format!("{path}.meta"))) else { return out };
            if let Ok(n) = yaml::parse_range(&b, 0..b.len()) {
                sprite_names(&n, &mut out);
            }
            out
        });
        names.get(&id).cloned()
    }

    fn inline(&mut self, n: &Node) -> Option<String> {
        if let Some(r) = n.as_ref() {
            return Some(self.target(r.file_id, r.guid));
        }
        match n {
            Node::Scalar(s) if s.text.chars().count() > 300 => {
                let head: String = s.text.chars().take(120).collect();
                Some(format!("{head:?}... ({} characters)", s.text.chars().count()))
            }
            Node::Scalar(s) if s.text.contains(['\n', '\r']) => Some(format!("{:?}", s.text)),
            Node::Scalar(s) => Some(s.text.clone()),
            Node::Seq(v) if v.is_empty() => Some("[]".into()),
            Node::Map(m) if m.is_empty() => Some("{}".into()),
            Node::Map(m) if m.len() <= 4 && m.iter().all(|(_, v)| matches!(v, Node::Scalar(s) if s.text.len() < 24)) => {
                Some(format!("({})", m.iter().map(|(k, v)| format!("{k} {}", v.text().unwrap())).collect::<Vec<_>>().join(", ")))
            }
            _ => None,
        }
    }

    fn print(&mut self, n: &Node, at: &str, indent: usize, changed: &[String], out: &mut String) {
        let pad = "  ".repeat(indent);
        let mark = |p: &str| {
            let hit = changed.iter().any(|c| c == p || c.strip_prefix(p).is_some_and(|r| r.starts_with('.')));
            if hit { " *" } else { "" }
        };
        match n {
            Node::Map(m) => {
                for (k, v) in m {
                    if indent == 1 && HIDDEN.contains(&k.as_str()) {
                        continue;
                    }
                    let path = if at.is_empty() { k.clone() } else { format!("{at}.{k}") };
                    match self.inline(v) {
                        Some(t) => {
                            let _ = writeln!(out, "{pad}{k}: {t}{}", mark(&path));
                        }
                        None => {
                            let count = if let Node::Seq(s) = v { format!(" ({} items)", s.len()) } else { String::new() };
                            let _ = writeln!(out, "{pad}{k}:{count}{}", mark(&path));
                            self.print(v, &path, indent + 1, changed, out);
                        }
                    }
                }
            }
            Node::Seq(v) => {
                for (i, e) in v.iter().enumerate().take(self.items) {
                    let path = format!("{at}.Array.data[{i}]");
                    match self.inline(e) {
                        Some(t) => {
                            let _ = writeln!(out, "{pad}[{i}] {t}{}", mark(&path));
                        }
                        None => {
                            let _ = writeln!(out, "{pad}[{i}]");
                            self.print(e, &path, indent + 1, changed, out);
                        }
                    }
                }
                if v.len() > self.items {
                    let _ = writeln!(out, "{pad}... {} more items; raise max_items or name this field", v.len() - self.items);
                }
            }
            Node::Scalar(s) => {
                let _ = writeln!(out, "{pad}{}", s.text);
            }
        }
    }
}

pub fn sprite_names(n: &Node, out: &mut HashMap<i64, String>) {
    match n {
        Node::Map(m) => {
            for (k, v) in m {
                match (k.as_str(), v) {
                    ("nameFileIdTable", Node::Map(t)) => {
                        out.extend(t.iter().filter_map(|(k, v)| Some((v.text()?.parse().ok()?, k.clone()))));
                    }
                    ("internalIDToNameTable", Node::Seq(t)) => {
                        for e in t {
                            let id = match e.get("first") {
                                Some(Node::Map(f)) => f.first().and_then(|(_, v)| v.text()?.parse().ok()),
                                _ => None,
                            };
                            if let (Some(id), Some(name)) = (id, e.str("second")) {
                                out.insert(id, name.to_string());
                            }
                        }
                    }
                    _ => sprite_names(v, out),
                }
            }
        }
        Node::Seq(v) => v.iter().for_each(|v| sprite_names(v, out)),
        Node::Scalar(_) => {}
    }
}

pub fn descend<'a>(n: &'a Node, field: &str) -> Option<&'a Node> {
    let mut at = n;
    for part in field.replace(".Array.data[", "[").replace('[', ".[").split('.').filter(|p| !p.is_empty()) {
        at = match part.strip_prefix('[').and_then(|p| p.strip_suffix(']')) {
            Some(i) => at.items().get(i.parse::<usize>().ok()?)?,
            None => match at.get(part) {
                Some(v) => v,
                None => at.get(&format!("m_{}{}", part.get(..1)?.to_uppercase(), part.get(1..)?))?,
            },
        };
    }
    Some(at)
}

pub fn values(index: &Index, asset: &str, object: Option<&str>, component: Option<&str>, field: Option<&str>, items: usize) -> Answer {
    let path = resolve_readable(index, asset)?;
    if !is_scanned(&path) {
        return Err(format!("{path} is not a Unity text asset, so it has no stored values to show. asset_links can still tell what uses it."));
    }
    let l = Loader::new(index).load(&path)?;
    let mut shown: Vec<&Object> = vec![];
    let mut out = String::new();
    if holds_objects(&path) {
        let id = match object {
            Some(o) => pick(&l, o)?,
            None if l.roots.len() == 1 => l.roots[0],
            None => return Err(format!("{path} has {} root objects; say which object to read.", l.roots.len())),
        };
        let o = l.object(id).unwrap();
        let _ = writeln!(out, "{path} / {} (&{id})", l.paths().get(&id).cloned().unwrap_or_else(|| o.kind.clone()));
        if o.unreadable {
            let _ = writeln!(out, "The contents of this object cannot be read without Unity.");
        }
        match component {
            None => {
                shown.push(o);
                shown.extend(l.comps(id));
            }
            Some(_) => shown.extend(l.comps(id)),
        }
    } else {
        let _ = writeln!(out, "{path}");
        shown.extend(l.objects.iter().filter(|o| match object {
            Some(t) => t.strip_prefix('&').map_or(o.data.str("m_Name") == Some(t), |i| i.parse() == Ok(o.id)),
            None => true,
        }));
    }
    if let Some(c) = component {
        let all: Vec<String> = shown.iter().map(|o| type_name(index, o)).collect();
        shown.retain(|o| type_name(index, o).eq_ignore_ascii_case(c) || o.kind.eq_ignore_ascii_case(c));
        if shown.is_empty() {
            return Err(format!("No {c} there. It has: {}", all.join(", ")));
        }
    } else if shown.is_empty() {
        return Err(format!("Nothing in {path} matches that object."));
    }
    let mut p = Printer { index, l: &l, paths: l.paths(), items, sprites: HashMap::new() };
    let mut found = false;
    let mut starred = false;
    let many = 25;
    for o in shown.iter().take(many) {
        let name = o.data.str("m_Name").filter(|_| !holds_objects(&path)).map(|n| format!(" \"{n}\"")).unwrap_or_default();
        let head = format!("{}{name} &{}{}\n", type_name(index, o), o.id, off(o, "m_Enabled"));
        match field {
            None => {
                out.push_str(&head);
                p.print(&o.data, "", 1, &o.overrides, &mut out);
                starred |= !o.overrides.is_empty();
            }
            Some(f) => {
                if let Some(n) = descend(&o.data, f) {
                    found = true;
                    out.push_str(&head);
                    match p.inline(n) {
                        Some(t) => {
                            let _ = writeln!(out, "  {f}: {t}");
                        }
                        None => {
                            let _ = writeln!(out, "  {f}:");
                            p.print(n, f, 2, &o.overrides, &mut out);
                        }
                    }
                }
            }
        }
    }
    if shown.len() > many {
        let _ = writeln!(out, "... {} more parts; name one with object or component", shown.len() - many);
    }
    if field.is_some() && !found {
        return Err(format!("No field \"{}\" there. A field left at its default may not be stored in the file.", field.unwrap()));
    }
    if starred {
        out.push_str("* changed by this file compared with its source prefab\n");
    }
    notes(&l, &mut out);
    Ok(out)
}

fn in_folder(path: &str, folder: Option<&str>) -> bool {
    let Some(f) = folder.map(|f| f.replace('\\', "/")) else { return true };
    let f = f.trim_matches('/').to_lowercase();
    let p = path.to_lowercase();
    p.starts_with(&format!("{f}/")) || p.starts_with(&format!("assets/{f}/")) || p == f
}

fn unread_note(index: &Index, folder: Option<&str>, relevant: fn(&str) -> bool, out: &mut String) {
    let mut bad: Vec<&String> = index
        .files
        .iter()
        .filter(|(p, f)| f.problem.is_some() && relevant(p) && in_folder(p, folder))
        .map(|(p, _)| p)
        .collect();
    let Some(first) = bad.iter().min().copied() else { return };
    let why = index.files[first].problem.as_deref().unwrap_or_default();
    bad.retain(|p| *p != first);
    let more = if bad.is_empty() { String::new() } else { format!(" and {} more", bad.len()) };
    let _ = writeln!(out, "Not searched, because it could not be read: {first} ({why}){more}");
}

pub fn find(index: &Index, name: Option<&str>, component: Option<&str>, folder: Option<&str>, page: &Page) -> Answer {
    if name.is_none() && component.is_none() {
        return Err("Give a name, a component, or both.".into());
    }
    let name = name.map(str::to_lowercase);
    let wanted = component.map(|c| c.trim_end_matches(".cs").to_lowercase());
    let mut scripts: HashMap<(Guid, i64), bool> = HashMap::new();
    let mut hits: BTreeMap<&str, Vec<i64>> = BTreeMap::new();
    for (path, f) in index.files.iter().filter(|(p, _)| holds_objects(p) && in_folder(p, folder)) {
        let mut owners: HashSet<i64> = HashSet::new();
        if let Some(w) = &wanted {
            for o in &f.objs {
                let yes = match o.script {
                    Some(s) => *scripts.entry(s).or_insert_with(|| {
                        index.script_name(s).is_some_and(|n| {
                            let n = n.to_lowercase();
                            n == *w || n.rsplit('.').next() == Some(w)
                        })
                    }),
                    None => o.class != 1 && o.class != 1001 && !o.stripped && o.kind.eq_ignore_ascii_case(w),
                };
                if yes && !o.stripped {
                    owners.insert(o.owner);
                }
            }
        }
        for o in &f.objs {
            let named = |n: &str| o.name.as_ref().is_some_and(|x| x.to_lowercase().contains(n));
            let ok = match (&name, &wanted) {
                (Some(n), None) => named(n),
                (Some(n), Some(_)) => o.class == 1 && owners.contains(&o.id) && (named(n) || o.stripped),
                (None, _) => o.class == 1 && owners.contains(&o.id),
            };
            if ok {
                hits.entry(path).or_default().push(o.id);
            }
        }
    }
    let mut loader = Loader::new(index);
    let total: usize = hits.values().map(Vec::len).sum();
    let mut out = format!("{total} match(es) in {} file(s)\n", hits.len());
    let mut n = 0;
    for (path, ids) in &hits {
        let start = n;
        n += ids.len();
        if n <= page.offset || start >= page.offset + page.limit {
            continue;
        }
        let _ = writeln!(out, "{path}");
        let loaded = loader.load(path);
        let paths = loaded.as_ref().map(|l| l.paths()).unwrap_or_default();
        for (i, id) in ids.iter().enumerate() {
            if start + i < page.offset || start + i >= page.offset + page.limit {
                continue;
            }
            let instance = index.files[*path].objs.iter().find(|o| o.id == *id && o.class == 1001);
            match (paths.get(id), instance) {
                (Some(p), _) => {
                    let _ = writeln!(out, "  {p}  &{id}");
                }
                (None, Some(o)) => {
                    let _ = writeln!(out, "  {} (placed prefab)", o.name.as_deref().unwrap_or("?"));
                }
                _ => {
                    let _ = writeln!(out, "  &{id}");
                }
            }
        }
    }
    page.more(total, &mut out);
    let placed = placements(index, hits.keys().copied().filter(|p| p.ends_with(".prefab")));
    if !placed.is_empty() {
        let list: Vec<&str> = placed.iter().take(5).map(String::as_str).collect();
        let _ = writeln!(
            out,
            "These prefabs are also placed inside {} other file(s), which contain the same objects: {}{}",
            placed.len(),
            list.join(", "),
            if placed.len() > 5 { ", ..." } else { "" }
        );
    }
    unread_note(index, folder, holds_objects, &mut out);
    Ok(out)
}

/// Files that hold instances of the given prefabs, directly or through others.
fn placements<'a>(index: &Index, prefabs: impl Iterator<Item = &'a str>) -> Vec<String> {
    let start: HashSet<String> = prefabs.map(str::to_string).collect();
    let mut seen = start.clone();
    let mut todo: Vec<String> = start.iter().cloned().collect();
    while let Some(p) = todo.pop() {
        let g = index.files.get(&p).map_or(0, |f| f.guid);
        for u in index.users.get(&g).into_iter().flatten() {
            let places = index.files[u].links.iter().any(|l| l.role == Role::Source && l.guid == g);
            if places && seen.insert(u.clone()) {
                todo.push(u.clone());
            }
        }
    }
    let mut v: Vec<String> = seen.difference(&start).cloned().collect();
    v.sort();
    v
}

/// Name of the field a reference is stored in.
fn field_at(src: &[u8], at: usize) -> String {
    let line_start = |p: usize| memchr::memrchr(b'\n', &src[..p]).map_or(0, |i| i + 1);
    let mut start = line_start(at);
    let head = String::from_utf8_lossy(&src[start..at]).into_owned();
    let trimmed = head.trim_start();
    let key = trimmed.trim_start_matches("- ").trim_end().trim_end_matches(':');
    if !key.is_empty() {
        return key.split(':').next().unwrap_or(key).to_string();
    }
    // An array element: the name is on the nearest line above that is a bare key.
    let indent = head.len() - trimmed.len();
    while start > 0 {
        let prev = line_start(start - 1);
        let line = String::from_utf8_lossy(&src[prev..start]).into_owned();
        let t = line.trim();
        if t.ends_with(':') && line.len() - line.trim_start().len() <= indent && !t.starts_with('-') {
            return format!("{}[]", t.trim_end_matches(':'));
        }
        start = prev;
    }
    "?".into()
}

/// Turns stored references into "Root/Child > Image.m_Sprite, line 12".
struct Places<'a> {
    index: &'a Index,
    loader: Loader<'a>,
    file: String,
    src: Vec<u8>,
    paths: HashMap<i64, String>,
}

impl<'a> Places<'a> {
    fn new(index: &'a Index) -> Self {
        Places { index, loader: Loader::new(index), file: String::new(), src: vec![], paths: HashMap::new() }
    }

    fn describe(&mut self, path: &str, link: &Link) -> String {
        if self.file != path {
            self.file = path.to_string();
            self.src = std::fs::read(self.index.root.join(path)).unwrap_or_default();
            self.paths = if holds_objects(path) { self.loader.load(path).map(|l| l.paths()).unwrap_or_default() } else { HashMap::new() };
        }
        if link.from == 0 {
            return if is_scanned(path) || link.at as usize >= self.src.len() || !crate::index::extension(path).starts_with(['a', 's', 'v', 'u', 't', 'i']) {
                "import settings (.meta)".into()
            } else {
                "named in the file".into()
            };
        }
        let line = line_of(&self.src, link.at as usize);
        let field = field_at(&self.src, link.at as usize);
        let Some(o) = self.index.files.get(path).and_then(|f| f.objs.iter().find(|o| o.id == link.from)) else {
            return format!("line {line}");
        };
        let kind = o
            .script
            .and_then(|s| self.index.script_name(s))
            .map_or_else(|| o.kind.to_string(), |n| n.rsplit('.').next().unwrap_or(&n).to_string());
        let place = if o.class == 1001 {
            format!("{} (placed prefab)", o.name.as_deref().unwrap_or("?"))
        } else {
            self.paths.get(&if o.class == 1 { o.id } else { o.owner }).cloned().unwrap_or_default()
        };
        let sep = if place.is_empty() { "" } else { " > " };
        format!("{place}{sep}{kind}.{field}, line {line}")
    }
}

pub fn links(index: &Index, asset: &str, uses: bool, page: &Page) -> Answer {
    let path = resolve(index, asset)?;
    let mut out = String::new();
    let mut places = Places::new(index);
    if uses {
        let f = index.files.get(&path).ok_or(format!("{path} belongs to a package that ships with Unity; only its users are tracked."))?;
        if let Some(p) = &f.problem {
            return Err(format!("{path} cannot be read: {p}"));
        }
        let mut targets: BTreeMap<String, usize> = BTreeMap::new();
        for l in f.links.iter().filter(|l| l.guid != 0 && l.guid != f.guid) {
            let name = if is_builtin(l.guid) {
                format!("Unity built-in resource {}", l.id)
            } else {
                index.path_of(l.guid).map(str::to_string).unwrap_or_else(|| {
                    let class = index.idents.get(&(l.guid, l.id)).map(|c| format!(", {c}")).unwrap_or_default();
                    format!("not found: {:032x}{class}", l.guid)
                })
            };
            *targets.entry(name).or_default() += 1;
        }
        let _ = writeln!(out, "{path} uses {} asset(s)", targets.len());
        for (t, n) in targets.iter().skip(page.offset).take(page.limit) {
            let _ = writeln!(out, "  {t}{}", if *n > 1 { format!(" (from {n} parts)") } else { String::new() });
        }
        page.more(targets.len(), &mut out);
        if targets.keys().any(|t| t.starts_with("not found")) {
            out.push_str("\"not found\" means deleted, or inside a package this tool does not read.\n");
        }
    } else {
        let g = index
            .files
            .get(&path)
            .map(|f| f.guid)
            .or_else(|| index.editor_assets.iter().find(|(_, p)| **p == path).map(|(g, _)| *g))
            .unwrap_or(0);
        if g == 0 {
            return Err(format!("{path} has no .meta file, so nothing can refer to it yet."));
        }
        let empty = vec![];
        let users = index.users.get(&g).unwrap_or(&empty);
        let _ = writeln!(out, "{path} is used by {} file(s)", users.len());
        for u in users.iter().skip(page.offset).take(page.limit) {
            let all: Vec<&Link> = index.files[u].links.iter().filter(|l| l.guid == g && l.role != Role::Origin).collect();
            // Overrides repeat the source prefab; the placement itself is enough.
            let main: Vec<&&Link> = all.iter().filter(|l| l.role != Role::Override).collect();
            let _ = writeln!(out, "  {u}");
            for l in main.iter().take(3) {
                let _ = writeln!(out, "    {}", places.describe(u, l));
            }
            if main.len() > 3 {
                let _ = writeln!(out, "    and {} more places", main.len() - 3);
            }
        }
        page.more(users.len(), &mut out);
        let mut blind = vec!["names built in C# code"];
        if path.contains("/Resources/") {
            blind.insert(0, "Resources.Load (this file is in a Resources folder)");
        }
        let _ = writeln!(out, "Not covered: {}.", blind.join("; "));
        unread_note(index, None, |_| true, &mut out);
    }
    Ok(out)
}

#[derive(PartialEq, Eq, Hash, Clone, Copy, PartialOrd, Ord)]
enum Fault {
    Script,
    Object,
    Asset,
    Unsure,
}

pub fn broken(index: &Index, folder: Option<&str>, kind: Option<&str>, page: &Page) -> Answer {
    let want = match kind {
        None => None,
        Some("script") => Some(Fault::Script),
        Some("object") => Some(Fault::Object),
        Some("asset") => Some(Fault::Asset),
        Some("unsure") => Some(Fault::Unsure),
        Some(k) => return Err(format!("Unknown kind \"{k}\". Use script, object, asset or unsure.")),
    };
    let ids: HashMap<Guid, HashSet<i64>> = index
        .files
        .iter()
        .filter(|(p, f)| f.guid != 0 && f.problem.is_none() && is_scanned(p))
        .map(|(_, f)| (f.guid, f.objs.iter().map(|o| o.id).collect()))
        .collect();
    let certain = index.unread_packages.is_empty();
    let mut loader = Loader::new(index);
    let mut merged: HashMap<Guid, HashSet<i64>> = HashMap::new();
    let mut all: Vec<(Fault, &str, &Link)> = vec![];
    let mut stale = 0;
    let mut files: Vec<_> = index.files.iter().filter(|(p, _)| in_folder(p, folder)).collect();
    files.sort_by_key(|f| f.0);
    for (path, f) in files {
        let own: HashSet<i64> = f.objs.iter().map(|o| o.id).collect();
        for l in &f.links {
            if l.role == Role::Origin || is_builtin(l.guid) {
                continue;
            }
            if l.guid == 0 {
                if l.role == Role::Script {
                    all.push((Fault::Script, path, l));
                } else if l.role == Role::Field && !own.contains(&l.id) {
                    all.push((Fault::Object, path, l));
                }
                continue;
            }
            let Some(target) = index.path_of(l.guid) else {
                let ident = index.idents.get(&(l.guid, l.id)).map(|i| i.as_ref());
                let fault = match l.role {
                    Role::Script if certain || in_project(index, ident) => Fault::Script,
                    Role::Override => continue,
                    _ if certain => Fault::Asset,
                    _ => Fault::Unsure,
                };
                all.push((fault, path, l));
                continue;
            };
            if matches!(l.role, Role::Script | Role::Source) || l.id == 0 || l.id == 100100000 {
                continue;
            }
            let Some(known) = ids.get(&l.guid) else { continue };
            if known.contains(&l.id) {
                continue;
            }
            // The object may come from a prefab nested inside the target.
            let inside = holds_objects(target)
                && merged
                    .entry(l.guid)
                    .or_insert_with(|| loader.load(target).map(|t| t.pos.keys().copied().collect()).unwrap_or_default())
                    .contains(&l.id);
            if !inside {
                if l.role == Role::Override { stale += 1 } else { all.push((Fault::Object, path, l)) }
            }
        }
    }
    let count = |k: Fault| all.iter().filter(|a| a.0 == k).count();
    let mut out = format!(
        "Scripts missing: {}\nPointing at an object that no longer exists: {}\nAssets missing: {}\nUnsure (deleted, or in a package this tool does not read): {}\n",
        count(Fault::Script), count(Fault::Object), count(Fault::Asset), count(Fault::Unsure)
    );
    if stale > 0 {
        let _ = writeln!(out, "Leftover prefab overrides whose object is gone (harmless): {stale}");
    }
    let mut list: Vec<_> = all.into_iter().filter(|a| want.map_or(a.0 != Fault::Unsure, |w| a.0 == w)).collect();
    list.sort_by(|a, b| (a.0, a.1, a.2.at).cmp(&(b.0, b.1, b.2.at)));
    let mut places = Places::new(index);
    let (mut last, mut head) = ("", None);
    for (fault, path, l) in list.iter().skip(page.offset).take(page.limit) {
        if head != Some(*fault) {
            head = Some(*fault);
            last = "";
            let _ = writeln!(out, "\n{}", match fault {
                Fault::Script => "MISSING SCRIPTS",
                Fault::Object => "MISSING OBJECTS",
                Fault::Asset => "MISSING ASSETS",
                Fault::Unsure => "UNSURE",
            });
        }
        if last != *path {
            last = path;
            let _ = writeln!(out, "{path}");
        }
        let what = match l.guid {
            0 if l.id == 0 => "no script set".to_string(),
            0 => format!("id {}", l.id),
            g => match (index.path_of(g), index.idents.get(&(g, l.id))) {
                (Some(p), _) => format!("id {} in {p}", l.id),
                (None, Some(i)) => format!("{i}, {g:032x}"),
                (None, None) => format!("{g:032x}"),
            },
        };
        let _ = writeln!(out, "  {} -> {what}", places.describe(path, l));
    }
    page.more(list.len(), &mut out);
    if want.is_none() && !certain {
        out.push_str("\nUse kind=\"unsure\" to list the unsure ones.\n");
    }
    unread_note(index, folder, |_| true, &mut out);
    Ok(out)
}
