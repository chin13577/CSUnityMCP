//! Answers questions about assets as short plain text.

use crate::index::{extension, is_builtin, is_scanned, line_of, parse_guid, Guid, Index, Link, Role};
use crate::scene::{stored, within, Loaded, Loader, Object, Override};
use crate::yaml::{self, Node};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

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
    /// A star was printed, so it has to be explained.
    starred: bool,
}

impl<'a> Printer<'a> {
    fn new(index: &'a Index, l: &'a Loaded, items: usize) -> Self {
        Printer { index, l, paths: l.paths(), items, sprites: HashMap::new(), starred: false }
    }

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

    /// Every value that fits on a line, with its field. The parts of one, such
    /// as x and y, follow it with the length of its name; others have 0.
    fn leaves(&mut self, n: &Node, at: String, out: &mut Vec<(String, String, usize)>) {
        if !at.is_empty() && let Some(t) = self.inline(n) {
            if let (Node::Map(m), None) = (n, n.as_ref()) {
                out.extend(m.iter().filter_map(|(k, v)| Some((format!("{at}.{k}"), v.text().map(|t| if t == "-0" { "0" } else { t })?.to_string(), at.len()))));
            }
            // Unity writes 0 both ways, which means nothing.
            let t = if let Node::Map(_) = n { t.replace(" -0,", " 0,").replace(" -0)", " 0)") } else { t };
            out.push((at, if t == "-0" { "0".into() } else { t }, 0));
            return;
        }
        match n {
            Node::Map(m) => {
                for (k, v) in m.iter().filter(|(k, _)| !at.is_empty() || !HIDDEN.contains(&k.as_str()) && k != "m_Name") {
                    self.leaves(v, if at.is_empty() { k.clone() } else { format!("{at}.{k}") }, out);
                }
            }
            Node::Seq(v) => v.iter().enumerate().for_each(|(i, v)| self.leaves(v, format!("{at}[{i}]"), out)),
            Node::Scalar(_) => {}
        }
    }

    /// A star for a value that this file overrides, and what the placed prefab
    /// holds there when that is something else.
    fn mark(&mut self, n: &Node, at: &str, changed: &[Override]) -> String {
        let size = format!("{at}.Array.size");
        let hits: Vec<&Override> = match n {
            Node::Seq(_) => changed.iter().filter(|c| c.path == at || c.path == size).collect(),
            _ => changed.iter().filter(|c| within(&c.path, at)).collect(),
        };
        let shown = self.inline(n);
        if hits.is_empty() || shown.is_none() && !matches!(n, Node::Seq(_)) {
            return String::new();
        }
        self.starred = true;
        let mut source = Some(n.clone());
        for c in hits {
            let part = c.path[at.len()..].trim_start_matches('.');
            match (part, &mut source) {
                ("Array.size", _) => return format!(" * source: {} items", c.source.as_ref().and_then(Node::text).unwrap_or("0")),
                ("", _) => source = c.source.clone(),
                (part, Some(Node::Map(m))) => match &c.source {
                    Some(s) => m.iter_mut().filter(|(k, _)| k == part).for_each(|(_, v)| *v = s.clone()),
                    None => m.retain(|(k, _)| k != part),
                },
                _ => {}
            }
        }
        match source {
            None => " * source: nothing stored".into(),
            Some(s) if s.same(n) => " *".into(),
            Some(s) => format!(" * source: {}", self.inline(&s).unwrap_or_default()),
        }
    }

    fn print(&mut self, n: &Node, at: &str, indent: usize, changed: &[Override], out: &mut String) {
        let pad = "  ".repeat(indent);
        match n {
            Node::Map(m) => {
                for (k, v) in m {
                    if indent == 1 && HIDDEN.contains(&k.as_str()) {
                        continue;
                    }
                    let path = if at.is_empty() { k.clone() } else { format!("{at}.{k}") };
                    let star = self.mark(v, &path, changed);
                    match self.inline(v) {
                        Some(t) => {
                            let _ = writeln!(out, "{pad}{k}: {t}{star}");
                        }
                        None => {
                            let count = if let Node::Seq(s) = v { format!(" ({} items)", s.len()) } else { String::new() };
                            let _ = writeln!(out, "{pad}{k}:{count}{star}");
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
                            let _ = writeln!(out, "{pad}[{i}] {t}{}", self.mark(e, &path, changed));
                        }
                        None => {
                            let _ = writeln!(out, "{pad}[{i}]");
                            self.print(e, &path, indent + 1, changed, out);
                        }
                    }
                }
                if v.len() > self.items {
                    let hidden = |c: &&Override| (self.items..v.len()).any(|i| within(&c.path, &format!("{at}.Array.data[{i}]")));
                    let some = changed.iter().any(|c| hidden(&c)).then_some(", some of them overridden in this file").unwrap_or_default();
                    let _ = writeln!(out, "{pad}... {} more items{some}; raise max_items or name this field", v.len() - self.items);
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

/// Follows a field name and returns it spelled as Unity does.
pub fn canonical<'a>(root: &'a Node, field: &str) -> Option<(String, &'a Node)> {
    let mut at = root;
    let mut out = String::new();
    for part in field.replace(".Array.data[", "[").replace('[', ".[").split('.').filter(|p| !p.is_empty()) {
        if let Some(i) = part.strip_prefix('[').and_then(|p| p.strip_suffix(']')) {
            let i: usize = i.trim().parse().ok()?;
            at = at.items().get(i)?;
            let _ = write!(out, ".Array.data[{i}]");
            continue;
        }
        // Material properties are lists of single named entries.
        if let Some(i) = at.items().iter().position(|i| matches!(i, Node::Map(m) if m.len() == 1 && m[0].0 == part)) {
            at = at.items()[i].get(part)?;
            let _ = write!(out, ".Array.data[{i}].{part}");
            continue;
        }
        let key = if at.get(part).is_some() { part.to_string() } else { format!("m_{}{}", part.get(..1)?.to_uppercase(), part.get(1..)?) };
        at = at.get(&key)?;
        if !out.is_empty() {
            out.push('.');
        }
        out.push_str(&key);
    }
    (!out.is_empty()).then_some((out, at))
}

/// The same value in the prefabs the object comes from, as far as they set it.
fn trail(index: &Index, levels: &[(Rc<Loaded>, i64)], at: &str, out: &mut String) {
    for (i, (l, id)) in levels.iter().enumerate() {
        let Some(o) = l.object(*id) else { return };
        let sets = o.overrides.iter().any(|c| within(&c.path, at));
        if !sets && i + 1 < levels.len() {
            continue;
        }
        let value = match stored(&o.data, at) {
            None => "nothing stored".into(),
            Some(n) => Printer::new(index, l, 0).inline(&n).unwrap_or_else(|| "several values".into()),
        };
        let _ = writeln!(out, "    in {}: {value}{}", l.path, if sets { ", overridden there" } else { "" });
    }
}

/// One field with its value and the files that set it. None: no such field.
/// Otherwise whether this file overrides it.
fn traced(p: &mut Printer, loader: &mut Loader, o: &Object, field: &str, out: &mut String) -> Option<bool> {
    let (at, n) = canonical(&o.data, field)?;
    let here = o.overrides.iter().any(|c| within(&c.path, &at));
    match p.inline(n) {
        Some(t) => {
            let _ = writeln!(out, "  {field}: {t}{}", if here { ", overridden in this file" } else { "" });
        }
        None => {
            let _ = writeln!(out, "  {field}:");
            p.print(n, &at, 2, &o.overrides, out);
        }
    }
    trail(p.index, &loader.levels(p.l, o), &at, out);
    Some(here)
}

/// The file and the object in it that something in a running game comes from.
fn home(index: &Index, scene: &str, object: &str) -> Result<(String, String), String> {
    let parts: Vec<&str> = object.split('/').collect();
    // What a game makes from a prefab is called after it.
    let Some(i) = parts.iter().rposition(|p| p.ends_with("(Clone)")) else {
        let known = index.files.contains_key(scene);
        return if known { Ok((scene.to_string(), object.to_string())) } else { Err(format!("{object} was made by the game, moved out of its scene, or stands in one that is not saved")) };
    };
    let name = parts[i].trim_end_matches("(Clone)").trim_end();
    let end = format!("/{name}.prefab");
    let mut found: Vec<&str> = index.files.keys().filter(|p| p.ends_with(&end)).map(String::as_str).collect();
    found.sort_unstable();
    match found[..] {
        [one] => Ok((one.to_string(), [&[name], &parts[i + 1..]].concat().join("/"))),
        [] => Err(format!("{object} was made by the game, and no prefab is called {name}")),
        _ => Err(format!("{object} was made by the game from one of these: {}", found.join(", "))),
    }
}

fn numbers(text: &str) -> Vec<f64> {
    text.split(|c: char| !(c.is_ascii_digit() || "+-.eE".contains(c))).filter_map(|n| n.parse().ok()).collect()
}

/// Where the values are stored that keep something from being seen. Each cause
/// comes from the add-on: scene, object, component, and fields with the values
/// they have now, separated by tabs.
pub fn behind(index: &Index, causes: &[String]) -> String {
    const MOST: usize = 5;
    let mut out = String::new();
    let mut loader = Loader::new(index);
    let mut overridden = false;
    for cause in causes.iter().take(MOST) {
        let parts: Vec<&str> = cause.split('\t').collect();
        let [scene, object, component, fields @ ..] = &parts[..] else { continue };
        let found = home(index, scene, object).and_then(|(asset, name)| {
            let l = loader.load(&asset)?;
            let id = pick(&l, &name).map_err(|_| format!("{object} is not in {asset} under this name, or not only once. The game may have made or renamed it"))?;
            Ok((l, id))
        });
        let (l, id) = match found {
            Ok(f) => f,
            Err(e) => {
                let _ = writeln!(out, "Not found in a file: {e}.");
                continue;
            }
        };
        let Some(o) = l.object(id).into_iter().chain(l.comps(id)).find(|o| type_name(index, o) == *component) else {
            let _ = writeln!(out, "Not found in a file: {} has no {component} on {object}.", l.path);
            continue;
        };
        let mut p = Printer::new(index, &l, 10);
        let _ = writeln!(out, "Stored in {} / {} (&{id}), {component}:", l.path, p.paths.get(&id).map_or("?", String::as_str));
        for f in fields {
            let (field, now) = f.split_once('=').unwrap_or((f, ""));
            overridden |= traced(&mut p, &mut loader, o, field, &mut out).unwrap_or(false);
            let (is, was) = (numbers(now), canonical(&o.data, field).and_then(|f| p.inline(f.1)).map_or(vec![], |t| numbers(&t)));
            if !is.is_empty() && (is.len() != was.len() || is.iter().zip(&was).any(|(a, b)| (a - b).abs() > 0.001 * a.abs().max(1.0))) {
                let _ = writeln!(out, "    BUT NOW it is ({}): it was changed after it was loaded, by a script, an animation or by hand", now.replace(' ', ", "));
            }
        }
    }
    if causes.len() > MOST {
        let _ = writeln!(out, "... and {} more causes; name an object further down", causes.len() - MOST);
    }
    if overridden {
        out.push_str("change_preview with drop_override=true gives an overridden value back to the nested prefab.\n");
    }
    out
}

/// Values that say where a placed prefab stands and what it is called. Unity
/// calls them default overrides and stores them whether they differ or not.
fn placement(o: &Object, path: &str) -> bool {
    const FIELDS: &[&str] = &["m_LocalPosition", "m_LocalRotation", "m_AnchoredPosition", "m_SizeDelta", "m_AnchorMin", "m_AnchorMax", "m_Pivot"];
    match o.class {
        1 => path == "m_Name",
        4 | 224 => FIELDS.iter().any(|f| within(path, f)),
        _ => false,
    }
}

/// Every value that a file overrides on the prefabs placed in it.
pub fn overridden(index: &Index, asset: &str, object: Option<&str>, component: Option<&str>, field: Option<&str>) -> Answer {
    const MOST: usize = 100;
    let path = resolve_readable(index, asset)?;
    if !holds_objects(&path) {
        return Err(format!("{path} is not a prefab or scene, so there are no prefabs placed in it."));
    }
    let l = Loader::new(index).load(&path)?;
    let mut todo: Vec<i64> = match object {
        Some(o) => vec![pick(&l, o)?],
        None => l.roots.iter().rev().copied().collect(),
    };
    // The object that stands for a whole placed prefab, by instance.
    let instance = |id: &i64| l.object(*id).and_then(|o| o.origin).map(|o| o.0);
    let parents: HashMap<i64, i64> = l.children.iter().flat_map(|(p, c)| c.iter().map(|c| (*c, *p))).collect();
    let is_top = |id: &i64| instance(id).is_some() && parents.get(id).and_then(instance) != instance(id);
    let tops: HashMap<i64, i64> = l.objects.iter().filter(|o| o.class == 1 && is_top(&o.id)).filter_map(|o| Some((instance(&o.id)?, o.id))).collect();
    let mut p = Printer::new(index, &l, 0);
    let show = |p: &mut Printer, n: &Node| p.inline(n).map_or("?".to_string(), |t| if t.is_empty() { "empty".into() } else { t });
    let (mut count, mut objects, mut placed, mut last) = (0, 0, HashSet::new(), None);
    let mut body = String::new();
    while let Some(id) = todo.pop() {
        todo.extend(l.children.get(&id).into_iter().flatten().rev());
        let mut rows: Vec<String> = vec![];
        let mut kinds: HashMap<String, usize> = HashMap::new();
        for o in l.object(id).into_iter().chain(l.comps(id)) {
            let kind = type_name(index, o);
            let nth = kinds.entry(kind.clone()).or_default();
            *nth += 1;
            if component.is_some_and(|c| !kind.eq_ignore_ascii_case(c) && !o.kind.eq_ignore_ascii_case(c)) {
                continue;
            }
            let kind = if *nth > 1 { format!("{kind}#{nth}") } else { kind };
            let only = field.map(|f| canonical(&o.data, f).map(|f| f.0));
            let mut seen = HashSet::new();
            for c in &o.overrides {
                let wanted = only.as_ref().is_none_or(|f| f.as_ref().is_some_and(|f| within(&c.path, f)));
                if !wanted || within(&c.path, "m_LocalEulerAnglesHint") || c.path == "m_RootOrder" || !seen.insert(&c.path) {
                    continue;
                }
                if field.is_none() && is_top(&id) && placement(o, &c.path) {
                    placed.insert(id);
                    continue;
                }
                let now = stored(&o.data, &c.path);
                let source = match (&c.source, &now) {
                    (None, _) => "nothing stored".to_string(),
                    (Some(a), Some(b)) if a.same(b) => "the same".into(),
                    (Some(a), _) => show(&mut p, a),
                };
                let now = now.map_or("nothing".into(), |n| show(&mut p, &n));
                let name = c.path.replace(".Array.data[", "[").replace(".Array.size", " (number of entries)");
                rows.push(format!("    {kind}.{name}: {now}  source: {source}\n"));
            }
        }
        if rows.is_empty() {
            continue;
        }
        objects += 1;
        if count < MOST {
            let of = instance(&id);
            let top = of.and_then(|i| tops.get(&i));
            if of != last && let (Some(i), Some(top)) = (of, top) {
                let _ = writeln!(body, "{} (&{top}), placed from {}:", p.paths[top], l.places.get(&i).map_or("?", String::as_str));
            }
            last = of;
            // What is in a placed prefab goes on from the path of that.
            if top != Some(&id) {
                let full = p.paths.get(&id).map_or("?", String::as_str);
                let _ = writeln!(body, "  {} (&{id})", top.and_then(|t| full.strip_prefix(p.paths[t].as_str())).unwrap_or(full));
            }
            rows.iter().take(MOST - count).for_each(|r| body.push_str(r));
        }
        count += rows.len();
    }
    let scope = object.map(|o| format!(" in {o}")).unwrap_or_default();
    let mut out = match count {
        0 if l.places.is_empty() => format!("{path} has no prefabs placed in it that could be read, so it overrides nothing.\n"),
        0 => format!("{path} overrides no such value{scope}.\n"),
        _ => format!("{path} overrides {count} values on {objects} objects{scope}. source: what the placed prefab holds there.\n"),
    };
    out.push_str(&body);
    if count > MOST {
        let _ = writeln!(out, "... {} more; name an object further down, a component or a field", count - MOST);
    }
    if !placed.is_empty() {
        let _ = writeln!(out, "Left out: name, position, rotation, size and anchors of {} placed prefabs themselves. component_values shows them for one of them.", placed.len());
    }
    notes(&l, &mut out);
    Ok(out)
}

pub fn values(index: &Index, asset: &str, object: Option<&str>, component: Option<&str>, field: Option<&str>, items: usize) -> Answer {
    let path = resolve_readable(index, asset)?;
    if !is_scanned(&path) {
        return Err(format!("{path} is not a Unity text asset, so it has no stored values to show. asset_links can still tell what uses it."));
    }
    let mut loader = Loader::new(index);
    let l = loader.load(&path)?;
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
    let mut p = Printer::new(index, &l, items);
    let mut found = false;
    let many = 25;
    for o in shown.iter().take(many) {
        let name = o.data.str("m_Name").filter(|_| !holds_objects(&path)).map(|n| format!(" \"{n}\"")).unwrap_or_default();
        let head = format!("{}{name} &{}{}\n", type_name(index, o), o.id, off(o, "m_Enabled"));
        match field {
            None => {
                out.push_str(&head);
                p.print(&o.data, "", 1, &o.overrides, &mut out);
            }
            Some(f) => {
                let before = out.len();
                out.push_str(&head);
                if traced(&mut p, &mut loader, o, f, &mut out).is_some() {
                    found = true;
                } else {
                    out.truncate(before);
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
    if p.starred {
        out.push_str("* overridden in this file. source: what the placed prefab holds there, if it differs\n");
    }
    notes(&l, &mut out);
    Ok(out)
}

/// Whether a path ends in this pattern, in which * stands for any part of a name.
fn fits_name(path: &str, pattern: &str) -> bool {
    let want: Vec<String> = pattern.trim_matches('/').split('/').map(|p| regex::escape(p).replace("\\*", "[^/]*")).collect();
    regex::Regex::new(&format!("(?i)(^|/){}$", want.join("/"))).is_ok_and(|r| r.is_match(path))
}

/// Values of similar objects in which a few differ from most of the others.
pub fn odd(index: &Index, asset: &str, objects: &str, component: Option<&str>) -> Answer {
    let path = resolve_readable(index, asset)?;
    if !holds_objects(&path) {
        return Err(format!("{path} is not a prefab or scene."));
    }
    let l = Loader::new(index).load(&path)?;
    let paths = l.paths();
    let mut group: Vec<(i64, &String)> = paths.iter().filter(|(_, p)| fits_name(p, objects)).map(|(i, p)| (*i, p)).collect();
    group.sort_by(|a, b| a.1.cmp(b.1).then(a.0.cmp(&b.0)));
    if group.len() < 3 {
        let have = if group.is_empty() { String::new() } else { format!(": {}", group.iter().map(|g| g.1.as_str()).collect::<Vec<_>>().join(", ")) };
        return Err(format!("{} objects in {path} fit \"{objects}\"{have}. At least 3 are needed to tell which one is odd. * stands for any part of a name, as in *Btn/Label.", group.len()));
    }
    let mut p = Printer::new(index, &l, usize::MAX);
    // Component and field, then the value of each object that has it.
    let mut all: BTreeMap<(String, String), Vec<(usize, String)>> = BTreeMap::new();
    let mut part_of: HashMap<(String, String), usize> = HashMap::new();
    for (n, (id, own)) in group.iter().enumerate() {
        let mut seen: HashMap<String, usize> = HashMap::new();
        let parts: Vec<&Object> = l.object(*id).into_iter().chain(l.comps(*id)).collect();
        for o in parts {
            let kind = type_name(index, o);
            let nth = seen.entry(kind.clone()).or_default();
            *nth += 1;
            if component.is_some_and(|c| !kind.eq_ignore_ascii_case(c) && !o.kind.eq_ignore_ascii_case(c)) {
                continue;
            }
            let kind = if *nth > 1 { format!("{kind}#{nth}") } else { kind };
            all.entry((kind.clone(), String::new())).or_default().push((n, "there".into()));
            let mut leaves = vec![];
            p.leaves(&o.data, String::new(), &mut leaves);
            for (field, value, whole) in leaves {
                if whole > 0 {
                    part_of.insert((kind.clone(), field.clone()), whole);
                }
                // Each object refers to itself and its own children by another path.
                all.entry((kind.clone(), field)).or_default().push((n, value.replace(&format!("-> {own}"), "-> (itself)")));
            }
        }
    }
    let mut out = format!("{} objects in {path} fit \"{objects}\".\n", group.len());
    let (mut found, mut mixed) = (0, vec![]);
    let has_parts: HashSet<(&str, &str)> = part_of.iter().map(|((k, f), n)| (k.as_str(), &f[..*n])).collect();
    // Values without a majority as a whole; only then are their parts of interest.
    let mut split: HashSet<(&str, &str)> = HashSet::new();
    let missing = |all: &BTreeMap<_, Vec<(usize, String)>>, kind: &str| {
        let has = all.get(&(kind.to_string(), String::new())).map_or(0, Vec::len);
        has * 2 <= group.len()
    };
    for ((kind, field), values) in &all {
        if !field.is_empty() && missing(&all, kind) {
            continue;
        }
        if part_of.get(&(kind.clone(), field.clone())).is_some_and(|n| !split.contains(&(kind.as_str(), &field[..*n]))) {
            continue;
        }
        let mut full: Vec<&str> = vec!["(none)"; group.len()];
        for (n, v) in values {
            full[*n] = v;
        }
        // What a missing component would have held is no news.
        let holders: HashSet<usize> = all[&(kind.clone(), String::new())].iter().map(|v| v.0).collect();
        let at: Vec<usize> = (0..group.len()).filter(|n| field.is_empty() || holders.contains(n)).collect();
        let mut count: BTreeMap<&str, usize> = BTreeMap::new();
        at.iter().for_each(|n| *count.entry(full[*n]).or_default() += 1);
        let Some((most, times)) = count.iter().max_by_key(|c| c.1).filter(|_| count.len() > 1) else { continue };
        let name = if field.is_empty() { kind.clone() } else { format!("{kind}.{field}") };
        if times * 2 <= at.len() {
            if has_parts.contains(&(kind.as_str(), field.as_str())) {
                split.insert((kind, field));
            } else {
                mixed.push(name);
            }
            continue;
        }
        found += 1;
        if found > 60 {
            continue;
        }
        let short = |v: &str| if v.chars().count() > 120 { format!("{}...", v.chars().take(120).collect::<String>()) } else { v.to_string() };
        let _ = writeln!(out, "{name}: {} in {times}, but", short(most));
        for n in at.iter().filter(|n| full[**n] != *most).take(12) {
            let _ = writeln!(out, "  {} in {} (&{})", short(full[*n]), group[*n].1, group[*n].0);
        }
        let others = at.len() - times;
        if others > 12 {
            let _ = writeln!(out, "  ... and {} more", others - 12);
        }
    }
    if found == 0 {
        out.push_str("No value differs in only a few of them.\n");
    } else if found > 60 {
        let _ = writeln!(out, "... {} more fields; name one component", found - 60);
    }
    if !mixed.is_empty() {
        let _ = writeln!(out, "Without a common value, so not compared: {}{}", mixed.iter().take(20).cloned().collect::<Vec<_>>().join(", "), if mixed.len() > 20 { format!(" and {} more", mixed.len() - 20) } else { String::new() });
    }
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
    for (path, f) in index.files.iter().filter(|(p, _)| holds_objects(p)) {
        let mut owners: HashSet<i64> = HashSet::new();
        if let Some(w) = &wanted {
            for o in &f.objs {
                let yes = match o.script {
                    Some(s) => *scripts.entry(s).or_insert_with(|| {
                        index.script_name(s).is_some_and(|n| is_type(&n, w))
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
    let mut placing = placements(index, hits.keys().copied().filter(|p| p.ends_with(".prefab")));
    placing.retain(|p| in_folder(p, folder));
    hits.retain(|p, _| in_folder(p, folder));
    let own: usize = hits.values().map(Vec::len).sum();
    let end = page.offset.saturating_add(page.limit);
    // Merging takes time, so only the files on this page are merged.
    let shown: Vec<&String> = placing.iter().take(end.saturating_sub(own)).skip(page.offset.saturating_sub(own)).collect();
    let nested = nested_hits(index, &shown, &hits, name.as_deref(), wanted.as_deref());
    let sure = shown.len() == placing.len();
    let extra: Vec<&String> = if sure { nested.iter().map(|(p, _)| p).collect() } else { placing.iter().collect() };
    let files = hits.len() + extra.iter().filter(|p| !hits.contains_key(p.as_str())).count();
    let mut out = format!(
        "{}{files} file(s) contain a match. Nested prefabs and variants are included, at every depth.\n",
        if sure { "" } else { "Up to " }
    );
    let mut n = 0;
    if own > page.offset {
        let _ = writeln!(out, "\nStored in the file itself: {own} match(es) in {} file(s)", hits.len());
    }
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
    if !nested.is_empty() {
        let _ = writeln!(out, "\nComing from a nested prefab: {}{} file(s)", if sure { "" } else { "up to " }, extra.len());
        for (_, line) in &nested {
            let _ = writeln!(out, "{line}");
        }
    }
    page.more(own + placing.len(), &mut out);
    unread_note(index, folder, holds_objects, &mut out);
    Ok(out)
}

/// Those of the files that really get matching objects from prefabs placed in
/// them, each with a line that says how many and from where. The files are merged
/// to find out, since they may remove or rename what they place.
fn nested_hits(
    index: &Index,
    paths: &[&String],
    hits: &BTreeMap<&str, Vec<i64>>,
    name: Option<&str>,
    wanted: Option<&str>,
) -> Vec<(String, String)> {
    let next = AtomicUsize::new(0);
    let work = || {
        let mut loader = Loader::new(index);
        let mut found = vec![];
        while let Some(path) = paths.get(next.fetch_add(1, Ordering::Relaxed)) {
            found.extend(nested_line(&mut loader, path, hits, name, wanted).map(|line| (path.to_string(), line)));
        }
        found
    };
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 4).min(paths.len());
    let mut found: Vec<(String, String)> = std::thread::scope(|s| {
        let running: Vec<_> = (0..workers).map(|_| s.spawn(work)).collect();
        running.into_iter().flat_map(|w| w.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    });
    found.sort();
    found
}

fn nested_line(loader: &mut Loader, path: &str, hits: &BTreeMap<&str, Vec<i64>>, name: Option<&str>, wanted: Option<&str>) -> Option<String> {
    let index = loader.index;
    let l = match loader.load(path) {
        Ok(l) => l,
        Err(why) => return Some(format!("{path}  (places a prefab with matches, but could not be merged: {why})")),
    };
    let mut count = 0;
    let mut from: BTreeSet<&str> = BTreeSet::new();
    for go in l.objects.iter().filter(|o| o.class == 1) {
        if name.is_some_and(|n| !l.name(go.id).to_lowercase().contains(n)) {
            continue;
        }
        let source = match wanted {
            Some(w) => l.comps(go.id).filter(|c| c.from.is_some()).find(|c| is_type(&type_name(index, c), w)).and_then(|c| c.from.as_deref()),
            None => go.from.as_deref(),
        };
        // A placed prefab that was itself given the name is listed as stored here.
        let listed = |i: i64| hits.get(path).is_some_and(|h| h.contains(&i));
        let root = |i: i64| index.files[path].objs.iter().any(|o| o.id == i && o.name.as_deref() == Some(l.name(go.id)));
        if wanted.is_none() && go.origin.is_some_and(|(i, _)| listed(i) && root(i)) {
            continue;
        }
        if let Some(p) = source {
            count += 1;
            from.insert(p);
        }
    }
    if count == 0 {
        return None;
    }
    let more = if from.len() > 3 { format!(" and {} more", from.len() - 3) } else { String::new() };
    let list = from.into_iter().take(3).collect::<Vec<_>>().join(", ");
    Some(format!("{path}  ({count} match(es), from {list}{more})"))
}

/// Whether a type, with or without its namespace, is the one asked for in lower case.
fn is_type(name: &str, wanted: &str) -> bool {
    let n = name.to_lowercase();
    n == wanted || n.rsplit('.').next() == Some(wanted)
}

/// Files that hold instances of the given prefabs, directly or through others,
/// including those of the given prefabs that hold another one.
fn placements<'a>(index: &Index, prefabs: impl Iterator<Item = &'a str>) -> BTreeSet<String> {
    let mut todo: Vec<String> = prefabs.map(str::to_string).collect();
    let mut seen = BTreeSet::new();
    while let Some(p) = todo.pop() {
        let g = index.files.get(&p).map_or(0, |f| f.guid);
        for u in index.users.get(&g).into_iter().flatten() {
            let places = index.files[u].links.iter().any(|l| l.role == Role::Source && l.guid == g);
            if places && seen.insert(u.clone()) {
                todo.push(u.clone());
            }
        }
    }
    seen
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_one_out() {
        let dir = std::env::temp_dir().join(format!("csum-odd-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Assets")).unwrap();
        let mut s = String::from("%YAML 1.1\n%TAG !u! tag:unity3d.com,2011:\n");
        for i in 1..=4 {
            let (id, volume) = (i * 10, if i == 3 { "0.5" } else { "1" });
            let _ = writeln!(s, "--- !u!1 &{id}\nGameObject:\n  m_Component:\n  - component: {{fileID: {}}}\n  - component: {{fileID: {}}}\n  m_Name: Row{i}\n  m_IsActive: 1", id + 1, id + 2);
            let _ = writeln!(s, "--- !u!4 &{}\nTransform:\n  m_GameObject: {{fileID: {id}}}\n  m_RootOrder: {i}\n  m_LocalPosition: {{x: {i}, y: {}, z: 0}}\n  m_Turn: {{x: {}, y: 1}}\n  m_Children: []\n  m_Father: {{fileID: 0}}", id + 1, if i == 2 { 7 } else { 5 }, if i == 4 { "-0" } else { "0" });
            let _ = writeln!(s, "--- !u!82 &{}\nAudioSource:\n  m_GameObject: {{fileID: {id}}}\n  m_Volume: {volume}\n  Loop: 0", id + 2);
        }
        std::fs::write(dir.join("Assets/s.unity"), s).unwrap();
        std::fs::write(dir.join("Assets/s.unity.meta"), "fileFormatVersion: 2\nguid: 000000000000000000000000000000aa\n").unwrap();
        let mut index = Index::new(dir.clone());
        index.refresh();
        let out = odd(&index, "Assets/s.unity", "row*", None).unwrap();
        assert!(out.contains("AudioSource.m_Volume: 1 in 3, but\n  0.5 in Row3 (&30)"), "{out}");
        assert!(!out.contains("Loop") && !out.contains("m_Turn") && out.contains("not compared: Transform.m_LocalPosition.x, Transform.m_RootOrder"), "{out}");
        assert!(out.contains("Transform.m_LocalPosition.y: 5 in 3, but\n  7 in Row2") && !out.contains("Position.z"), "{out}");
        assert!(odd(&index, "Assets/s.unity", "Row1", None).unwrap_err().contains("At least 3"));
        assert!(fits_name("A/OkBtn/Label", "*Btn/Label") && !fits_name("A/OkBtn/x/Label", "*Btn/Label") && !fits_name("A/Label2", "Label"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn find_follows_nested_prefabs() {
        let dir = std::env::temp_dir().join(format!("csum-find-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Assets/Sub")).unwrap();
        let w = |n: &str, guid: u32, s: &str| {
            std::fs::write(dir.join("Assets").join(n), format!("%YAML 1.1\n%TAG !u! tag:unity3d.com,2011:\n{s}")).unwrap();
            std::fs::write(dir.join("Assets").join(format!("{n}.meta")), format!("fileFormatVersion: 2\nguid: {guid:032x}\n")).unwrap();
        };
        let place = |id: u32, guid: u32, removed: &str| {
            format!("--- !u!1001 &{id}\nPrefabInstance:\n  m_Modification:\n    m_TransformParent: {{fileID: 0}}\n    m_Modifications: []\n    m_RemovedComponents:{removed}\n  m_SourcePrefab: {{fileID: 100100000, guid: {guid:032x}, type: 3}}\n")
        };
        w("Cell.prefab", 1, "--- !u!1 &10\nGameObject:\n  m_Component:\n  - component: {fileID: 11}\n  - component: {fileID: 12}\n  m_Name: Cell\n  m_IsActive: 1\n--- !u!4 &11\nTransform:\n  m_GameObject: {fileID: 10}\n  m_Children: []\n  m_Father: {fileID: 0}\n--- !u!65 &12\nBoxCollider:\n  m_GameObject: {fileID: 10}\n");
        w("Row.prefab", 2, &place(100, 1, " []"));
        w("Sub/Deep.unity", 3, &(place(300, 2, " []") + &place(400, 1, " []")));
        w("Bare.unity", 4, &place(500, 1, &format!("\n    - {{fileID: 12, guid: {:032x}, type: 3}}", 1)));
        let mut index = Index::new(dir.clone());
        index.refresh();
        let ask = |folder: Option<&str>, offset, limit| find(&index, None, Some("BoxCollider"), folder, &Page { offset, limit }).unwrap();
        let out = ask(None, 0, 40);
        assert!(out.starts_with("3 file(s) contain a match.") && out.contains("1 match(es) in 1 file(s)\nAssets/Cell.prefab"), "{out}");
        assert!(out.contains("Assets/Sub/Deep.unity  (2 match(es), from Assets/") && out.contains("Assets/Row.prefab  (1 match(es), from Assets/Cell.prefab)"), "{out}");
        assert!(!out.contains("Bare"), "{out}");
        // The source prefab lies outside the folder searched.
        let out = ask(Some("Sub"), 0, 40);
        assert!(out.starts_with("1 file(s)") && out.contains("Deep.unity") && !out.contains("Cell.prefab\n"), "{out}");
        // Pages run on from the stored matches into the nested ones.
        let out = ask(None, 0, 1);
        assert!(out.contains("3 more; continue with offset=1") && out.starts_with("Up to 4 file(s)") && !out.contains("Row.prefab"), "{out}");
        let out = ask(None, 1, 2);
        assert!(out.contains("Row.prefab") && !out.contains("Deep.unity") && out.contains("1 more; continue with offset=3"), "{out}");
        assert!(ask(None, 3, 1).contains("Deep.unity"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
