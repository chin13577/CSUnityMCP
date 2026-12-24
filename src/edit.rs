//! Changes stored values by replacing only the bytes of that value, or by adding
//! or removing overrides when the object comes from a nested prefab.

use crate::csharp::{self, Kind};
use crate::index::{extension, is_scanned, parse_guid, Guid, Index};
use crate::query::{canonical, descend, holds_objects, pick, resolve, resolve_readable, sprite_names, type_name, HIDDEN};
use crate::scene::{stored, within, Loaded, Loader, Object, Override};
use crate::unity::{self, Bridge, State};
use crate::yaml::{self, Node};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

pub struct Change {
    pub object: Option<String>,
    pub component: Option<String>,
    pub field: String,
    /// None: remove this file's override, so that the nested prefab's value holds.
    pub value: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub path: String,
    pub before: Vec<u8>,
    pub after: Vec<u8>,
    /// What changes, line by line.
    pub report: String,
    /// One line per change.
    pub items: Vec<String>,
}

/// Works out the new contents of the file. Writes nothing.
pub fn plan(index: &Index, asset: &str, changes: &[Change]) -> Result<Plan, String> {
    if changes.is_empty() {
        return Err("No changes were given.".into());
    }
    let path = resolve_readable(index, asset)?;
    writable(&index.root, &path)?;
    let before = std::fs::read(index.root.join(&path)).map_err(|e| format!("cannot open {path}: {e}"))?;
    let mut bytes = before.clone();
    let mut report = format!("{path}\n");
    let mut items = vec![];
    let mut whole: Vec<String> = vec![];
    for (i, c) in changes.iter().enumerate() {
        let (next, what, mut notes) = one(index, &path, &bytes, c).map_err(|e| match changes.len() {
            1 => e,
            _ => format!("Change {} ({}): {e}\nNone of the changes were prepared.", i + 1, c.field),
        })?;
        let _ = writeln!(report, "{what}");
        items.push(if notes.is_empty() { what } else { format!("{what} (note: {})", notes.join(" ")) });
        for f in notes.extract_if(.., |n| n.starts_with(WHOLE)) {
            let f = f[WHOLE.len()..].to_string();
            if !whole.contains(&f) {
                whole.push(f);
            }
        }
        for n in notes {
            let _ = writeln!(report, "  Note: {n}");
        }
        bytes = next;
    }
    if !whole.is_empty() {
        let _ = writeln!(report, "  Note: without a fraction until now: {}. If one of them only takes whole numbers, Unity will drop the fraction.", whole.join(", "));
    }
    if bytes == before {
        return Err("The file already holds these values; there is nothing to change.".into());
    }
    let _ = write!(report, "Lines:\n{}", lines(&before, &bytes, 200));
    Ok(Plan { path, before, after: bytes, report, items })
}

/// Only text assets that really lie inside this project's Assets folder.
fn writable(root: &Path, path: &str) -> Result<(), String> {
    if !path.starts_with("Assets/") || path.split('/').any(|p| p == "..") {
        return Err(format!("{path} is outside the Assets folder, so it is never changed."));
    }
    if !is_scanned(path) {
        return Err(format!("{path} is not a Unity text asset with stored values."));
    }
    let real = |p: PathBuf| std::fs::canonicalize(&p).map_err(|e| format!("cannot open {}: {e}", p.display()));
    if !real(root.join(path))?.starts_with(real(root.join("Assets"))?) {
        return Err(format!("{path} is a link to somewhere outside the Assets folder, so it is never changed."));
    }
    Ok(())
}

/// Every line that differs, numbered: old lines as before, new lines as after.
fn lines(old: &[u8], new: &[u8], most: usize) -> String {
    let (old, new) = (String::from_utf8_lossy(old), String::from_utf8_lossy(new));
    let diff = similar::TextDiff::from_lines(old.as_ref(), new.as_ref());
    let mut out = String::new();
    let mut n = 0;
    for op in diff.ops().iter().filter(|o| o.tag() != similar::DiffTag::Equal) {
        for c in diff.iter_changes(op) {
            n += 1;
            if n > most {
                continue;
            }
            let (sign, line) = match c.tag() {
                similar::ChangeTag::Delete => ('-', c.old_index()),
                _ => ('+', c.new_index()),
            };
            let _ = writeln!(out, "  {} {sign} {}", line.unwrap_or(0) + 1, short(c.value().trim_end_matches(['\r', '\n']), 200));
        }
    }
    if n > most {
        let _ = writeln!(out, "  ... {} more lines", n - most);
    }
    out
}

fn short(text: &str, most: usize) -> String {
    let all = text.chars().count();
    if all <= most {
        return text.to_string();
    }
    format!("{}... ({all} characters)", text.chars().take(most).collect::<String>())
}

/// The one object or component a change is about.
fn target<'a>(index: &Index, l: &'a Loaded, object: Option<&str>, component: Option<&str>) -> Result<&'a Object, String> {
    let (name, nth) = match component.and_then(|c| c.rsplit_once('#')) {
        Some((n, i)) if i.parse::<usize>().is_ok_and(|i| i > 0) => (Some(n), i.parse::<usize>().ok()),
        _ => (component, None),
    };
    let mut from: Vec<&Object>;
    if holds_objects(&l.path) {
        let id = match object {
            Some(o) => pick(l, o)?,
            None if l.roots.len() == 1 => l.roots[0],
            None => return Err(format!("{} has {} root objects; say which object to change.", l.path, l.roots.len())),
        };
        let go = l.object(id).ok_or("That object cannot be read.")?;
        if name.is_none_or(|n| n.eq_ignore_ascii_case("GameObject")) {
            return Ok(go);
        }
        from = l.comps(id).collect();
    } else {
        from = l.objects.iter().collect();
        if let Some(t) = object {
            from.retain(|o| t.strip_prefix('&').map_or(o.data.str("m_Name") == Some(t), |i| i.parse() == Ok(o.id)));
        }
    }
    let all: Vec<String> = from.iter().map(|o| type_name(index, o)).collect();
    if let Some(n) = name {
        from.retain(|o| type_name(index, o).eq_ignore_ascii_case(n) || o.kind.eq_ignore_ascii_case(n));
    }
    match (from.len(), nth) {
        (0, _) => Err(format!("No {} there. It has: {}", name.unwrap_or("object like that"), all.join(", "))),
        (1, None) => Ok(from[0]),
        (n, Some(i)) => from.get(i - 1).copied().ok_or(format!("There are only {n} of {}.", name.unwrap_or("them"))),
        (n, None) => match name {
            Some(c) => Err(format!("There are {n} {c} there. Say which one, counted from the top: {c}#1 to {c}#{n}.")),
            None => Err(format!("{} holds {n} parts: {}. Name one with component or object.", l.path, all.join(", "))),
        },
    }
}

fn walk_mut<'a>(n: &'a mut Node, path: &str) -> Option<&'a mut Node> {
    let mut at = n;
    for part in path.replace(".Array.data[", ".[").split('.') {
        at = match (part.strip_prefix('[').and_then(|p| p.strip_suffix(']')), at) {
            (Some(i), Node::Seq(v)) => v.get_mut(i.parse::<usize>().ok()?)?,
            (None, n) => n.get_mut(part)?,
            _ => return None,
        };
    }
    Some(at)
}

enum New {
    Text(String),
    /// id, and (guid, type) when it is in another file
    Ref(i64, Option<(Guid, u8)>),
}

impl New {
    fn reference(id: i64, other: Option<(Guid, u8)>) -> String {
        match other {
            None => format!("{{fileID: {id}}}"),
            Some((g, t)) => format!("{{fileID: {id}, guid: {g:032x}, type: {t}}}"),
        }
    }
    fn node(&self) -> Node {
        match self {
            New::Text(t) => Node::scalar(t.clone()),
            New::Ref(id, other) => {
                let mut m = vec![("fileID".to_string(), Node::scalar(id.to_string()))];
                if let Some((g, t)) = other {
                    m.push(("guid".into(), Node::scalar(format!("{g:032x}"))));
                    m.push(("type".into(), Node::scalar(t.to_string())));
                }
                Node::Map(m)
            }
        }
    }
}

fn load(index: &Index, path: &str, bytes: &[u8]) -> Result<std::rc::Rc<Loaded>, String> {
    let mut loader = Loader::new(index);
    loader.instead = Some((path.to_string(), bytes.to_vec()));
    loader.load(path)
}

/// Marks a note that names a field, so that all of these become one note.
const WHOLE: &str = "whole:";

fn one(index: &Index, path: &str, src: &[u8], c: &Change) -> Result<(Vec<u8>, String, Vec<String>), String> {
    let l = load(index, path, src)?;
    let o = target(index, &l, c.object.as_deref(), c.component.as_deref())?;
    let Some(value) = &c.value else {
        let (out, what) = give_back(index, path, src, &l, o, &c.field)?;
        return Ok((out, what, vec![]));
    };
    let parts = match canonical(&o.data, &c.field) {
        Some((field, old)) => parts(&field, old, value)?.map(|p| (field, p)),
        None => None,
    };
    let Some((field, parts)) = parts else {
        let (out, w, notes) = change(index, path, src, &l, o, &c.field, value)?;
        return Ok((out, format!("{}{}: {} -> {}{}", w.whose, w.field, w.from, w.to, w.after), notes));
    };
    let mut bytes = src.to_vec();
    let (mut said, mut notes, mut ends) = (vec![], vec![], (String::new(), ""));
    for (part, value) in &parts {
        // Read again each time, because the bytes before may have moved.
        let l = load(index, path, &bytes)?;
        let o = l.object(o.id).ok_or("That object cannot be read any more.")?;
        let (next, w, n) = change(index, path, &bytes, &l, o, part, value)?;
        ends = (w.whose, w.after);
        // Without this, a nested prefab would get an override for an equal value.
        if w.from != w.to {
            said.push(format!("{} {} -> {}", part[field.len()..].trim_start_matches('.'), w.from, w.to));
            notes.extend(n);
            bytes = next;
        }
    }
    let said = if said.is_empty() { "already holds this value".into() } else { said.join(", ") };
    Ok((bytes, format!("{}{field}: {said}{}", ends.0, ends.1), notes))
}

/// The single values in a value for a whole colour, vector or other group.
/// None: the field or the value is not a group.
fn parts(field: &str, old: &Node, v: &Value) -> Result<Option<Vec<(String, Value)>>, String> {
    let Node::Map(m) = old else { return Ok(None) };
    if old.as_ref().is_some() {
        return Ok(None);
    }
    let own: Vec<&(String, Node)> = m.iter().filter(|(k, _)| k != "serializedVersion").collect();
    let names: Vec<&str> = own.iter().map(|(k, _)| k.as_str()).collect();
    let given: Vec<(String, Value)> = match v {
        Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Value::Array(a) if own.iter().all(|(_, n)| n.text().is_some()) => {
            if a.len() != names.len() {
                return Err(format!("{field} needs {} values ({}), not {}.", names.len(), names.join(", "), a.len()));
            }
            names.iter().map(|n| n.to_string()).zip(a.iter().cloned()).collect()
        }
        Value::String(s) if names == ["r", "g", "b", "a"] || names == ["rgba"] => {
            let hex = s.strip_prefix('#').filter(|h| matches!(h.len(), 6 | 8) && h.bytes().all(|b| b.is_ascii_hexdigit()));
            let hex = hex.ok_or(format!("{field} is a colour: give #RRGGBB, #RRGGBBAA or its values, not {v}."))?;
            let bytes: Vec<u8> = (0..hex.len() / 2).filter_map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()).collect();
            if names == ["rgba"] {
                let mut all = own[0].1.text().and_then(|t| t.parse::<u32>().ok()).unwrap_or(u32::MAX).to_le_bytes();
                all[..bytes.len()].copy_from_slice(&bytes);
                vec![("rgba".into(), Value::from(u32::from_le_bytes(all)))]
            } else {
                let part = |b: &u8| fraction(*b as f64 / 255.0, true).parse::<f64>().map_or(Value::Null, Value::from);
                names.iter().map(|n| n.to_string()).zip(bytes.iter().map(part)).collect()
            }
        }
        _ => return Ok(None),
    };
    if given.is_empty() {
        return Err(format!("No values were given for {field}. It has: {}", names.join(", ")));
    }
    let mut out = vec![];
    for (name, v) in given {
        let Some((key, node)) = canonical(old, &name).filter(|(k, _)| k != "serializedVersion") else {
            return Err(format!("{field} has no \"{name}\". It has: {}", names.join(", ")));
        };
        // An entry of a list starts with its own dot.
        let at = format!("{field}.{}", key.trim_start_matches('.'));
        match parts(&at, node, &v)? {
            Some(more) => out.extend(more),
            None => out.push((at, v)),
        }
    }
    Ok(Some(out))
}

/// How one change reads: whose field it is, its values, and a remark.
struct What {
    whose: String,
    field: String,
    from: String,
    to: String,
    after: &'static str,
}

type Changed = (Vec<u8>, What, Vec<String>);

fn no_field(o: &Object, kind: &str, asked: &str) -> String {
    let names: Vec<&str> = match &o.data {
        Node::Map(m) => m.iter().map(|(k, _)| k.as_str()).filter(|k| !HIDDEN.contains(k)).collect(),
        _ => vec![],
    };
    format!(
        "{kind} has no stored field \"{asked}\". A field that was added to the script after this file was last saved is not in it yet; save the asset once in Unity. Stored fields: {}",
        names.join(", ")
    )
}

/// Why this field is never changed here.
fn locked(path: &str, l: &Loaded, o: &Object, field: &str) -> Option<String> {
    let top = field.split(['.', '[']).next().unwrap_or_default();
    let last = field.rsplit('.').next().unwrap_or_default();
    if HIDDEN.contains(&top) || top == "references" || top == "m_RootOrder" || last == "serializedVersion" || last == "rid" {
        return Some(format!("{field} is Unity's own bookkeeping and is not changed here."));
    }
    if o.class == 1660057539 {
        return Some("The list of a scene's root objects is Unity's own bookkeeping and is not changed here.".into());
    }
    if top == "m_LocalEulerAnglesHint" {
        return Some("m_LocalEulerAnglesHint is only a display hint. Change m_LocalRotation, which holds the real rotation.".into());
    }
    let root = o.class == 1 && field == "m_Name" && extension(path) == "prefab" && l.roots.first() == Some(&o.id);
    root.then(|| "The root of a prefab is always named after its file. Rename the file in Unity instead.".into())
}

const UNREADABLE: &str = "This object comes from a file only Unity can read, so it cannot be changed here.";
const INVENTED: &str = "Unity gave this nested object an id that cannot be worked out here. Change it in Unity.";

/// "Root/Child / Image."
fn whose(l: &Loaded, o: &Object, kind: &str) -> String {
    let go = if o.class == 1 { o.id } else { o.data.local_id("m_GameObject") };
    format!("{}{kind}.", l.paths().get(&go).map(|p| format!("{p} / ")).unwrap_or_default())
}

fn show(index: &Index, l: &Loaded, n: &Node) -> String {
    match (n.as_ref(), n.text()) {
        (Some(r), _) => name_of(index, l, r.file_id, r.guid),
        (_, Some("")) => "(empty)".to_string(),
        (_, Some(t)) => short(&t.replace('\n', "\\n"), 600),
        _ => String::new(),
    }
}

fn change(index: &Index, path: &str, src: &[u8], l: &Loaded, o: &Object, asked: &str, value: &Value) -> Result<Changed, String> {
    if o.unreadable {
        return Err(UNREADABLE.into());
    }
    let kind = type_name(index, o);
    let packed = canonical(&o.data, asked).is_none().then(|| in_block(index, o, asked, value)).flatten().transpose()?;
    let wanted = packed.as_ref().map_or(asked, |p| p.0.as_str());
    let Some((field, old)) = canonical(&o.data, wanted) else { return Err(no_field(o, &kind, asked)) };
    if let Some(why) = locked(path, l, o, &field) {
        return Err(why);
    }
    let script = script_of(o);
    let colour = || field.ends_with(".rgba").then_some(Kind::Whole { min: 0, max: u32::MAX.into() });
    let declared = script.and_then(|g| csharp::declared(index, g, &field)).or_else(colour);
    let mut notes = vec![];
    let new = if let Some((_, block, _)) = &packed {
        New::Text(block.clone())
    } else if old.as_ref().is_some() {
        let new = reference(index, l, o, &field, old, declared, value)?;
        if let New::Ref(id, None) = new {
            if id != 0 && !yaml::sections(src).map_err(|e| e.to_string())?.iter().any(|s| s.id == id) {
                return Err("That object sits inside a nested prefab and this file does not refer to it yet. Connect it once in Unity.".into());
            }
        }
        new
    } else if let Some(t) = old.text() {
        New::Text(scalar(declared, &field, t, value, &mut notes)?)
    } else {
        return Err(format!("{field} holds several values. Change one of them, such as {field}.x or {field}[0], or give a group such as {{\"x\": 1, \"y\": 2}}."));
    };
    let out = match o.origin {
        None => direct(src, o.id, &field, &new)?,
        Some(origin) if !o.invented => over(src, origin, &field, &new)?,
        Some(_) => return Err(INVENTED.into()),
    };
    let after = check(index, path, l, &out, o.id, &field, |a, b| {
        let mut a = a.data.clone();
        let Some(slot) = walk_mut(&mut a, &field) else { return false };
        *slot = new.node();
        a.same(&b.data)
    })?;
    let what = What {
        whose: whose(l, o, &kind),
        from: packed.as_ref().map_or_else(|| show(index, l, old), |p| p.2.0.clone()),
        to: packed.as_ref().map_or_else(|| show(index, &after, &new.node()), |p| p.2.1.clone()),
        after: if o.origin.is_some() { "  (override in this file; the nested prefab stays as it is)" } else { "" },
        field: if packed.is_some() { asked.to_string() } else { field },
    };
    Ok((out, what, notes))
}

/// Removes this file's overrides of a field and of all in it, so that what the
/// nested prefab holds is seen again. Returns the new contents and what changes.
fn give_back(index: &Index, path: &str, src: &[u8], l: &Loaded, o: &Object, asked: &str) -> Result<(Vec<u8>, String), String> {
    if o.unreadable {
        return Err(UNREADABLE.into());
    }
    let kind = type_name(index, o);
    let Some(origin) = o.origin else {
        return Err(format!("This {kind} is stored in {path} itself, not in a nested prefab, so it has no overrides. Give a value instead."));
    };
    if o.invented {
        return Err(INVENTED.into());
    }
    if let Some(list) = asked.strip_suffix(".Array.size").or(asked.strip_suffix(" (number of entries)")) {
        return Err(format!("The number of entries cannot be given back without the entries. Give back the whole list: {list}"));
    }
    const LINKED: &str = "belongs to a [SerializeReference] object, whose parts hang together. Give it back in Unity.";
    if asked.starts_with("managedReferences") {
        return Err(format!("{asked} {LINKED}"));
    }
    let (field, _) = canonical(&o.data, asked).ok_or_else(|| no_field(o, &kind, asked))?;
    if let Some(why) = locked(path, l, o, &field) {
        return Err(why);
    }
    if field.starts_with("m_LocalRotation.") {
        return Err("The four numbers of a rotation belong together. Give back m_LocalRotation.".into());
    }
    let (gone, left): (Vec<&Override>, Vec<&Override>) = o.overrides.iter().partition(|c| within(&c.path, &field));
    let (out, stored_here) = without(src, origin, &field)?;
    if stored_here != gone.len() {
        return Err(format!("{path} overrides {field} in a way that cannot be followed here, as with lists that Unity stores as one block. Give it back in Unity."));
    }
    if gone.is_empty() {
        let mut loader = Loader::new(index);
        let levels = loader.levels(l, o);
        let sets = levels.iter().find(|(l, id)| l.object(*id).is_some_and(|o| o.overrides.iter().any(|c| within(&c.path, &field))));
        let from = sets.or(levels.last()).map_or(String::new(), |(l, _)| format!(" It gets its value from {}; change it there, or give a value here.", l.path));
        return Err(format!("{path} does not override {field} of this {kind}.{from}"));
    }
    if gone.iter().any(|c| stored(&o.data, &c.path).is_some_and(|n| n.get("rid").is_some())) {
        return Err(format!("{field} {LINKED}"));
    }
    let list = field.rsplit_once(".Array.data[").map(|(list, _)| list);
    // An entry that only this file's longer list has cannot be given back alone.
    let after = check(index, path, l, &out, o.id, &field, |a, b| {
        let same = |c: &&Override| match (&c.source, stored(&b.data, &c.path)) {
            (Some(a), Some(b)) => a.same(&b),
            (None, None) => true,
            _ => false,
        };
        let (mut rest, mut now) = (a.data.clone(), b.data.clone());
        blank(&mut rest, &field);
        blank(&mut now, &field);
        b.overrides.iter().map(|c| &c.path).eq(left.iter().map(|c| &c.path)) && gone.iter().all(same) && rest.same(&now)
    })
    .map_err(|e| match list {
        Some(list) if gone.iter().any(|c| c.source.is_none()) => format!("{path} makes this list longer than the nested prefab does, so {field} cannot be given back alone. Give back the whole list: {list}"),
        _ => e,
    })?;
    let now = after.object(o.id).ok_or("That object cannot be read any more.")?;
    let mut said: Vec<String> = vec![];
    for c in &gone {
        let value = |l: &Loaded, o: &Object| stored(&o.data, &c.path).map(|n| show(index, l, &n));
        let part = c.path[field.len()..].replace(".Array.data[", "[").replace(".Array.size", " number of entries");
        let part = part.trim_start_matches(['.', ' ']);
        let none = if c.path.contains(".Array.data[") { "gone" } else { "not stored there, so its default" };
        let line = format!("{part}{}{} -> {}", if part.is_empty() { "" } else { " " }, value(l, o).unwrap_or_default(), value(&after, now).unwrap_or(none.into()));
        if !said.contains(&line) {
            said.push(line);
        }
    }
    let more = if said.len() > 12 { format!(" and {} more", said.len() - 12) } else { String::new() };
    said.truncate(12);
    Ok((out, format!("{}{field}: {}{more}  (override removed; the nested prefab's own value again)", whose(l, o, &kind), said.join(", "))))
}

/// Takes a value out, and the groups that are left empty by that.
fn blank(n: &mut Node, path: &str) {
    if path.ends_with(']') {
        if let Some(slot) = walk_mut(n, path) {
            *slot = Node::scalar("");
        }
        return;
    }
    let (above, key) = path.rsplit_once('.').unwrap_or(("", path));
    let group = if above.is_empty() { Some(&mut *n) } else { walk_mut(n, above) };
    let Some(Node::Map(m)) = group else { return };
    m.retain(|(k, _)| k != key);
    let empty = m.is_empty();
    if empty && !above.is_empty() {
        blank(n, above);
    }
}

type Block = (String, String, (String, String));

/// Unity stores lists of whole numbers as one block of hexadecimal digits.
/// Returns the list's field, its new block, and the old and new number.
fn in_block(index: &Index, o: &Object, field: &str, v: &Value) -> Option<Result<Block, String>> {
    let (list, i) = field.replace(".Array.data[", "[").strip_suffix(']')?.rsplit_once('[').map(|(l, i)| (l.to_string(), i.parse::<usize>()))?;
    let i = i.ok()?;
    let (path, old) = canonical(&o.data, &list)?;
    let old = old.text().filter(|t| !t.is_empty())?;
    let odd = || Some(Err(format!("{list} is stored as one block, and the size of its entries cannot be worked out here. Change it in Unity.")));
    let kind = script_of(o).and_then(|g| csharp::declared(index, g, &format!("{path}.Array.data[0]")));
    let width = match &kind {
        Some(Kind::Whole { max, .. }) => (128 - max.leading_zeros() as usize).div_ceil(8),
        Some(Kind::Bool) => 1,
        Some(Kind::Enum(_)) => 4,
        _ => return odd(),
    } * 2;
    if !old.len().is_multiple_of(width) || !old.bytes().all(|b| b.is_ascii_hexdigit()) {
        return odd();
    }
    if o.origin.is_some() {
        return Some(Err(format!("{list} comes from a nested prefab and is stored as one block. Change it in Unity.")));
    }
    let count = old.len() / width;
    if i >= count {
        return Some(Err(format!("{list} has {count} entries, numbered from 0.")));
    }
    let at = i * width..(i + 1) * width;
    let mut n: u64 = 0;
    for (k, b) in (at.start..at.end).step_by(2).enumerate() {
        n |= (u8::from_str_radix(&old[b..b + 2], 16).ok()? as u64) << (8 * k);
    }
    let signed = match &kind {
        Some(Kind::Whole { min: 0, .. }) | Some(Kind::Bool) => n as i128,
        _ => (((n << (64 - width * 4)) as i64) >> (64 - width * 4)) as i128,
    };
    let new = match scalar(kind, field, "0", v, &mut vec![]) {
        Ok(n) => n,
        Err(e) => return Some(Err(e)),
    };
    let bits = new.parse::<i128>().ok()?;
    if width == 8 && !(i32::MIN as i128..=u32::MAX as i128).contains(&bits) {
        return Some(Err(format!("{bits} does not fit in {field}.")));
    }
    let hex: String = bits.to_le_bytes()[..width / 2].iter().map(|b| format!("{b:02x}")).collect();
    Some(Ok((path, format!("{}{hex}{}", &old[..at.start], &old[at.end..]), (signed.to_string(), new))))
}

fn script_of(o: &Object) -> Option<Guid> {
    if o.class != 114 {
        return None;
    }
    parse_guid(o.data.get("m_Script")?.as_ref()?.guid?.as_bytes())
}

fn name_of(index: &Index, l: &Loaded, id: i64, guid: Option<&str>) -> String {
    if id == 0 {
        return "none".into();
    }
    match guid {
        Some(g) => {
            let path = parse_guid(g.as_bytes()).and_then(|g| index.path_of(g)).unwrap_or(g).to_string();
            if extension(&path) == "prefab" { path } else { format!("{path} (part {id})") }
        }
        None => match l.object(id) {
            None => format!("missing object {id}"),
            Some(o) => {
                let go = if o.class == 1 { id } else { o.data.local_id("m_GameObject") };
                format!("{} ({})", l.paths().get(&go).cloned().unwrap_or_default(), type_name(index, o))
            }
        },
    }
}

/// New text for a plain value, refusing what does not fit the field.
fn scalar(kind: Option<Kind>, field: &str, old: &str, v: &Value, notes: &mut Vec<String>) -> Result<String, String> {
    const TEXT: &[&str] = &["m_Text", "m_text", "m_Name", "m_TagString"];
    let number = |v: &Value| -> Option<String> {
        let n = v.as_number()?;
        if n.is_f64() {
            let f = n.as_f64()?;
            return (f.abs() <= f32::MAX as f64).then(|| if f == 0.0 { "0".into() } else { format!("{f}") });
        }
        Some(n.to_string())
    };
    let kind = if TEXT.contains(&field) { Some(Kind::Text) } else { kind };
    // Unity turns these line ends into plain ones when it reads the file.
    let plain = |s: &str| s.replace("\r\n", "\n");
    let list = matches!(&kind, Some(Kind::Other(t)) if t.ends_with("[]") || t.contains('<'));
    let digits = old.len() > 1 && old.len().is_multiple_of(2) && old.bytes().all(|b| b.is_ascii_hexdigit());
    let block = digits && (old.starts_with('0') || old.len().is_multiple_of(8) || old.bytes().any(|b| b.is_ascii_alphabetic()));
    if list || (kind.is_none() && block) {
        return Err(format!("{field} is, or may be, a whole list stored as one block. Change one entry of it, such as {field}[0]."));
    }
    let bad = |needs: &str| Err(format!("{field} needs {needs}, not {v}."));
    match kind {
        Some(Kind::Text) => match v {
            Value::String(s) => Ok(plain(s)),
            _ => bad("text"),
        },
        Some(Kind::Bool) => match v {
            Value::Bool(b) => Ok((*b as u8).to_string()),
            _ => bad("true or false"),
        },
        Some(Kind::Whole { min, max }) => match number(v).and_then(|n| n.parse::<i128>().ok()) {
            Some(n) if (min..=max).contains(&n) => Ok(n.to_string()),
            _ => bad(&format!("a whole number from {min} to {max}")),
        },
        Some(Kind::Enum(t)) => match number(v).and_then(|n| n.parse::<i64>().ok()) {
            Some(n) => Ok(n.to_string()),
            None => bad(&format!("the number of a {t} value")),
        },
        Some(Kind::Fraction { single }) => match v.as_f64().filter(|f| !single || f.abs() <= f32::MAX as f64) {
            Some(f) => Ok(fraction(f, single)),
            None => bad("a number"),
        },
        Some(Kind::Other(_)) | None => {
            let numeric = old.parse::<f64>().is_ok();
            match v {
                Value::Bool(b) if old == "0" || old == "1" => Ok((*b as u8).to_string()),
                Value::Number(_) if numeric => {
                    let n = number(v).ok_or("That number cannot be stored.")?;
                    // The parts of a colour always take fractions.
                    if n.contains('.') && !old.contains('.') && ![".r", ".g", ".b", ".a"].iter().any(|c| field.ends_with(c)) {
                        notes.push(format!("{WHOLE}{field}"));
                    }
                    Ok(n)
                }
                Value::String(s) if !numeric => Ok(plain(s)),
                _ if numeric => bad(&format!("a number, because it holds {old} now")),
                _ => bad("text"),
            }
        }
    }
}

/// The number as Unity stores it: a float keeps about seven digits.
fn fraction(f: f64, single: bool) -> String {
    let (plain, power) = if single { (format!("{}", f as f32), format!("{:e}", f as f32)) } else { (format!("{f}"), format!("{f:e}")) };
    if f == 0.0 {
        return "0".into();
    }
    if f.abs() < if single { 1e9 } else { 1e17 } { plain } else { power.replace('e', "e+") }
}

/// What an empty field of a built-in component may point at.
fn builtin_type(field: &str) -> Option<&'static str> {
    Some(match field {
        "m_Sprite" => "Sprite",
        "m_Material" => "Material",
        "m_Mesh" => "Mesh",
        "m_audioClip" | "m_AudioClip" => "AudioClip",
        "m_Controller" => "RuntimeAnimatorController",
        "m_TargetGraphic" => "Graphic",
        f if f.starts_with("m_Materials.Array.data[") => "Material",
        _ => return None,
    })
}

fn fits(index: &Index, want: &str, o: &Object) -> bool {
    let k = type_name(index, o);
    if o.class == 1 {
        return matches!(want, "GameObject" | "Object");
    }
    if k == want {
        return true;
    }
    let one_of = |l: &[&str]| l.contains(&k.as_str());
    let script = script_of(o);
    match want {
        "Object" => true,
        "Component" => o.data.local_id("m_GameObject") != 0,
        "MonoBehaviour" => script.is_some() && o.data.local_id("m_GameObject") != 0,
        "ScriptableObject" => script.is_some() && o.data.local_id("m_GameObject") == 0,
        "Transform" => k == "RectTransform",
        "Renderer" => k.ends_with("Renderer") && k != "CanvasRenderer",
        "Collider2D" => k.ends_with("Collider2D"),
        "Collider" => one_of(&["BoxCollider", "SphereCollider", "CapsuleCollider", "MeshCollider", "TerrainCollider", "WheelCollider", "CharacterController"]),
        "RuntimeAnimatorController" => one_of(&["AnimatorController", "AnimatorOverrideController"]),
        "TMP_Text" => one_of(&["TextMeshProUGUI", "TextMeshPro"]),
        "Graphic" | "MaskableGraphic" => one_of(&["Image", "RawImage", "Text", "TextMeshProUGUI"]) || inherits(index, script, want),
        "Selectable" => one_of(&["Button", "Toggle", "Slider", "Scrollbar", "Dropdown", "InputField", "TMP_Dropdown", "TMP_InputField"]) || inherits(index, script, want),
        _ => inherits(index, script, want),
    }
}

fn inherits(index: &Index, script: Option<Guid>, want: &str) -> bool {
    script.is_some_and(|g| csharp::lineage(index, g).iter().any(|n| n == want))
}

/// Type of whatever a reference points at now.
fn current_type(index: &Index, l: &Loaded, old: &Node) -> Option<String> {
    let r = old.as_ref().filter(|r| r.file_id != 0)?;
    let Some(g) = r.guid else { return l.object(r.file_id).map(|o| if o.class == 1 { "GameObject".into() } else { type_name(index, o) }) };
    let path = index.path_of(parse_guid(g.as_bytes())?)?;
    if is_scanned(path) {
        let other = Loader::new(index).load(path).ok()?;
        let o = other.object(r.file_id)?;
        return Some(if o.class == 1 { "GameObject".into() } else { type_name(index, o) });
    }
    match (extension(path).as_str(), r.file_id) {
        (e, 2800000) if IMAGES.contains(&e) => Some("Texture2D".into()),
        (e, _) if IMAGES.contains(&e) => Some("Sprite".into()),
        (_, 8300000) => Some("AudioClip".into()),
        (_, 12800000) => Some("Font".into()),
        _ => None,
    }
}

const IMAGES: &[&str] = &["png", "jpg", "jpeg", "tga", "psd", "tif", "tiff", "bmp", "exr", "hdr", "gif"];

#[allow(clippy::too_many_arguments)]
fn reference(index: &Index, l: &Loaded, o: &Object, field: &str, old: &Node, declared: Option<Kind>, v: &Value) -> Result<New, String> {
    const HOW: &str = "Give {\"asset\": \"Assets/...\"}, {\"object\": \"Root/Child\"}, or null to clear it.";
    let text = |k: &str| v.get(k).and_then(Value::as_str);
    let (asset, object) = match v {
        Value::Null => return Ok(New::Ref(0, None)),
        Value::String(s) => (Some(s.as_str()), None),
        Value::Object(m) if m.keys().all(|k| ["asset", "object", "component", "part"].contains(&k.as_str())) => (text("asset"), text("object")),
        _ => (None, None),
    };
    let component = text("component");
    let want = match declared {
        Some(Kind::Other(t)) => Some(t),
        _ => builtin_type(field).map(str::to_string).or_else(|| current_type(index, l, old)),
    };
    let Some(want) = want else {
        return Err(format!("{field} is empty and its type is not known here, so a wrong link could not be noticed. Connect it once in Unity."));
    };
    let choose = |from: Vec<&Object>, place: &str| -> Result<i64, String> {
        let all: Vec<String> = from.iter().map(|o| type_name(index, o)).collect();
        let hits: Vec<&&Object> = from
            .iter()
            .filter(|o| !o.unreadable && fits(index, &want, o) && component.is_none_or(|c| type_name(index, o).eq_ignore_ascii_case(c)))
            .collect();
        match hits[..] {
            [h] if h.invented => Err(format!("The id Unity uses for that object in {place} cannot be worked out here. Connect it in Unity.")),
            [h] => Ok(h.id),
            [] => Err(format!("{field} needs a {want}, and there is none in {place}. It has: {}", all.join(", "))),
            _ => Err(format!("{place} has {} parts that fit {field} ({want}). Say which with component.", hits.len())),
        }
    };
    if let Some(name) = object.filter(|_| asset.is_none()) {
        if o.data.local_id("m_GameObject") == 0 && o.class != 1 {
            return Err("An asset cannot point at an object in a scene or prefab this way.".into());
        }
        let id = pick(l, name)?;
        let go = l.object(id).ok_or("That object cannot be read.")?;
        let mut from = vec![go];
        if want != "Object" || component.is_some() {
            from.extend(l.comps(id));
        }
        return Ok(New::Ref(choose(from, name)?, None));
    }
    let Some(asset) = asset else { return Err(format!("{field} is a reference to a {want}. {HOW}")) };
    let path = resolve(index, asset).map_err(|e| format!("{e}\n{HOW}"))?;
    let guid = index.files.get(&path).map_or(0, |f| f.guid);
    if guid == 0 {
        return Err(format!("{path} has no .meta file yet. Let Unity import it first."));
    }
    let ext = extension(&path);
    if ext == "unity" {
        return Err("A scene cannot be linked from a field.".into());
    }
    if is_scanned(&path) {
        let other = Loader::new(index).load(&path)?;
        if ext == "prefab" {
            let root = *other.roots.first().ok_or(format!("{path} has no root object."))?;
            let mut from: Vec<&Object> = other.object(root).into_iter().collect();
            if want != "Object" {
                from.extend(other.comps(root));
            }
            return Ok(New::Ref(choose(from, &path)?, Some((guid, 3))));
        }
        let part = text("part");
        let from = other.objects.iter().filter(|o| part.is_none_or(|p| o.data.str("m_Name") == Some(p))).collect();
        return Ok(New::Ref(choose(from, &path)?, Some((guid, 2))));
    }
    let id = match (ext.as_str(), want.as_str()) {
        (e, "Texture" | "Texture2D") if IMAGES.contains(&e) => 2800000,
        (e, "Sprite") if IMAGES.contains(&e) => sprite(index, &path, text("part"))?,
        ("wav" | "mp3" | "ogg" | "aif" | "aiff", "AudioClip") => 8300000,
        ("ttf" | "otf", "Font") => 12800000,
        _ => return Err(format!("{field} needs a {want}, and this tool cannot tell whether {path} holds one. Connect it in Unity.")),
    };
    Ok(New::Ref(id, Some((guid, 3))))
}

fn sprite(index: &Index, path: &str, part: Option<&str>) -> Result<i64, String> {
    let b = std::fs::read(index.root.join(format!("{path}.meta"))).map_err(|e| format!("cannot open {path}.meta: {e}"))?;
    let meta = yaml::parse_range(&b, 0..b.len()).map_err(|e| format!("{path}.meta, {e}"))?;
    let importer = meta.get("TextureImporter").ok_or(format!("{path} is not imported as an ordinary image. Connect it in Unity."))?;
    if importer.str("textureType") != Some("8") {
        return Err(format!("{path} is not imported as a sprite. Change its Texture Type in Unity first."));
    }
    if importer.str("spriteMode") == Some("1") {
        return Ok(21300000);
    }
    let mut names = HashMap::new();
    sprite_names(&meta, &mut names);
    let mut list: Vec<&str> = names.values().map(String::as_str).collect();
    list.sort_unstable();
    let list = list.iter().take(20).copied().collect::<Vec<_>>().join(", ");
    let Some(part) = part else { return Err(format!("{path} is cut into several sprites. Name one with part: {list}")) };
    let hits: Vec<i64> = names.iter().filter(|(_, n)| *n == part).map(|(i, _)| *i).collect();
    match hits[..] {
        [id] => Ok(id),
        [] => Err(format!("{path} has no sprite called {part}. It has: {list}")),
        _ => Err(format!("{path} has several sprites called {part}. Connect it in Unity.")),
    }
}

fn line_start(src: &[u8], at: usize) -> usize {
    src[..at].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1)
}

fn after_line(src: &[u8], at: usize) -> usize {
    memchr::memchr(b'\n', &src[at..]).map_or(src.len(), |i| at + i + 1)
}

fn newline(src: &[u8], at: usize) -> &'static str {
    let end = after_line(src, at);
    if src[..end].ends_with(b"\r\n") { "\r\n" } else { "\n" }
}

/// Text ready to be put at `at`, quoted and wrapped as Unity would.
fn written(src: &[u8], at: usize, text: &str) -> Result<String, String> {
    let line = &src[line_start(src, at)..at];
    if line.contains(&b'{') || line.contains(&b'[') {
        let plain = !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-._".contains(&b));
        return if plain { Ok(text.to_string()) } else { Err("Only plain numbers can be put in this field.".into()) };
    }
    let lead = line.iter().take_while(|b| **b == b' ').count();
    let mut key = lead;
    while line[key..].starts_with(b"- ") && line[key..].contains(&b':') {
        key += 2;
    }
    let gap = if line.ends_with(b" ") || text.is_empty() { "" } else { " " };
    let t = yaml::encode(text, line.len() + gap.len(), key + 2);
    Ok(format!("{gap}{}", t.replace('\n', newline(src, at))))
}

fn replace(src: &[u8], range: std::ops::Range<usize>, with: &str) -> Vec<u8> {
    [&src[..range.start], with.as_bytes(), &src[range.end..]].concat()
}

/// Byte range of a stored `{fileID: ...}`, braces included.
fn braces(src: &[u8], n: &Node) -> Option<std::ops::Range<usize>> {
    let Node::Map(m) = n else { return None };
    let (Node::Scalar(first), Node::Scalar(last)) = (&m.first()?.1, &m.last()?.1) else { return None };
    if first.span.end == 0 || last.span.end == 0 {
        return None;
    }
    let start = src[..first.span.start].iter().rposition(|b| *b == b'{')?;
    let end = last.span.end + src[last.span.end..].iter().position(|b| *b == b'}')? + 1;
    let blank = |b: &[u8]| b.iter().all(|b| b.is_ascii_whitespace());
    (src[start + 1..first.span.start].trim_ascii() == b"fileID:" && blank(&src[last.span.end..end - 1])).then_some(start..end)
}

fn put(src: &[u8], at: &Node, new: &New) -> Result<Vec<u8>, String> {
    const LOST: &str = "The place of this value in the file could not be found, so nothing was prepared.";
    match (new, at) {
        (New::Ref(id, other), n) => Ok(replace(src, braces(src, n).ok_or(LOST)?, &New::reference(*id, *other))),
        (New::Text(t), Node::Scalar(s)) if s.span.end > 0 => Ok(replace(src, s.span.clone(), &written(src, s.span.start, t)?)),
        _ => Err(LOST.into()),
    }
}

fn section(src: &[u8], id: i64) -> Result<Node, String> {
    let all = yaml::sections(src).map_err(|e| e.to_string())?;
    let mut hits = all.iter().filter(|s| s.id == id && !s.stripped);
    match (hits.next(), hits.next()) {
        (Some(s), None) => Ok(yaml::parse_section(src, s).map_err(|e| e.to_string())?.1),
        _ => Err("This object is not stored in the file exactly once, so nothing was prepared.".into()),
    }
}

/// The object is stored in this file: replace its value.
fn direct(src: &[u8], id: i64, field: &str, new: &New) -> Result<Vec<u8>, String> {
    let data = section(src, id)?;
    let at = descend(&data, field).ok_or("This field is not stored in the file itself.")?;
    put(src, at, new)
}

const ODD: &str = "The overrides in this file are laid out in an unknown way. Change this in Unity.";

/// The lines of one stored override.
fn entry(src: &[u8], m: &Node) -> Option<std::ops::Range<usize>> {
    let Node::Map(t) = m.get("target")? else { return None };
    let Node::Scalar(first) = &t.first()?.1 else { return None };
    if first.span.end == 0 {
        return None;
    }
    let start = line_start(src, first.span.start);
    let lead = src[start..].iter().take_while(|b| **b == b' ').count();
    let end = after_line(src, braces(src, m.get("objectReference")?)?.end);
    src[start + lead..].starts_with(b"- target: {").then_some(start..end)
}

/// The file without its overrides of a field of a nested object, and how many
/// there were.
fn without(src: &[u8], (instance, id): (i64, i64), field: &str) -> Result<(Vec<u8>, usize), String> {
    let data = section(src, instance)?;
    let source = data.get("m_SourcePrefab").and_then(Node::as_ref).and_then(|r| r.guid).ok_or("The nested prefab has no source.")?;
    let mods = data.get("m_Modification").and_then(|m| m.get("m_Modifications")).map_or(&[][..], Node::items);
    let gone: Vec<&Node> = mods
        .iter()
        .filter(|m| m.get("target").and_then(Node::as_ref).is_some_and(|r| r.guid == Some(source) && r.file_id == id))
        .filter(|m| m.str("propertyPath").is_some_and(|p| within(p, field)))
        .collect();
    let lines: Vec<std::ops::Range<usize>> = gone.iter().map(|m| entry(src, m)).collect::<Option<_>>().ok_or(ODD)?;
    let mut out = src.to_vec();
    for r in lines.iter().rev() {
        out.drain(r.clone());
    }
    if let Some(first) = lines.first().filter(|_| gone.len() == mods.len()) {
        // Unity writes an empty list like this.
        let head = src[..first.start].trim_ascii_end().len();
        if !src[..head].ends_with(b" m_Modifications:") {
            return Err(ODD.into());
        }
        out.splice(head..head, *b" []");
    }
    Ok((out, gone.len()))
}

/// The object comes from a nested prefab: change or add an override.
fn over(src: &[u8], (instance, id): (i64, i64), field: &str, new: &New) -> Result<Vec<u8>, String> {
    let data = section(src, instance)?;
    let source = data.get("m_SourcePrefab").and_then(Node::as_ref).and_then(|r| r.guid).ok_or("The nested prefab has no source.")?;
    let mods = data.get("m_Modification").and_then(|m| m.get("m_Modifications")).map_or(&[][..], Node::items);
    let of = |m: &Node| m.get("target").and_then(Node::as_ref).filter(|r| r.guid == Some(source)).map(|r| r.file_id);
    if let Some(m) = mods.iter().rev().find(|m| of(m) == Some(id) && m.str("propertyPath") == Some(field)) {
        let (key, other) = if matches!(new, New::Text(_)) { ("value", "objectReference") } else { ("objectReference", "value") };
        if matches!(new, New::Text(_)) && m.local_id(other) != 0 {
            return Err("The stored override is of another kind. Change it in Unity.".into());
        }
        return put(src, m.get(key).ok_or("The stored override is incomplete.")?, new);
    }
    // Unity keeps overrides sorted by the object they are for.
    let after = mods.iter().rposition(|m| of(m) == Some(id)).or_else(|| mods.iter().rposition(|m| of(m).is_some_and(|o| o < id)));
    let sample = entry(src, mods.first().ok_or("This nested prefab has no overrides yet. Change one value in Unity first.")?).ok_or(ODD)?.start;
    let lead = src[sample..].iter().take_while(|b| **b == b' ').count();
    let at = match after {
        None => sample,
        Some(i) => entry(src, &mods[i]).ok_or(ODD)?.end,
    };
    let (nl, pad) = (newline(src, sample), " ".repeat(lead));
    let (value, link) = match new {
        New::Text(t) => (yaml::encode(t, lead + 9, lead + 4).replace('\n', nl), New::reference(0, None)),
        New::Ref(id, other) => (String::new(), New::reference(*id, *other)),
    };
    let name = yaml::encode(field, lead + 16, lead + 4);
    let text = [
        format!("{pad}- target: {{fileID: {id}, guid: {source}, type: 3}}"),
        format!("{pad}  propertyPath: {name}"),
        format!("{pad}  value: {value}"),
        format!("{pad}  objectReference: {link}"),
    ]
    .map(|l| l + nl)
    .concat();
    Ok(replace(src, at..at, &text))
}

/// Reads the new contents back: the changed object, before and now, must be as
/// `right` wants it, and every other value in the file must be what it was.
fn check(index: &Index, path: &str, old: &Loaded, bytes: &[u8], id: i64, field: &str, right: impl Fn(&Object, &Object) -> bool) -> Result<std::rc::Rc<Loaded>, String> {
    const STOP: &str = "The prepared file did not pass its own check, so the change was given up. Nothing was written.";
    let now = load(index, path, bytes).map_err(|e| format!("{STOP} ({e})"))?;
    // Notes mention objects by name, so a new name changes their wording.
    let notes = if field == "m_Name" { now.notes.len() == old.notes.len() } else { now.notes == old.notes };
    if now.objects.len() != old.objects.len() || !notes || now.roots != old.roots {
        return Err(STOP.into());
    }
    for (a, b) in old.objects.iter().zip(&now.objects) {
        let same = a.id == b.id && a.class == b.class && if a.id == id { right(a, b) } else { a.data.same(&b.data) };
        if !same {
            return Err(format!("{STOP} ({} {})", b.kind, b.id));
        }
    }
    Ok(now)
}

/// Puts `after` in place of `before`, through Unity when the project is open.
pub fn store(root: &Path, path: &str, before: &[u8], after: &[u8]) -> Result<String, String> {
    writable(root, path)?;
    let file = root.join(path);
    let read = || std::fs::read(&file).map_err(|e| format!("cannot open {path}: {e}"));
    if read()? != before {
        return Err(format!("{path} has changed since the preview. Nothing was written. Prepare the change again."));
    }
    match unity::state(root)? {
        State::Batch(pid) => Err(format!("A windowless Unity (process {pid}) is using this project. Nothing was written. Try again when it is done.")),
        State::Open(pid) => {
            Bridge::new(root).swap(pid, path, before, after)?;
            if read()? != after {
                return Err(format!("Unity reported success, but {path} does not hold the new contents. Look at it before going on."));
            }
            Ok("Unity is open and has loaded the new contents.".into())
        }
        State::Closed => {
            let name = file.file_name().ok_or("bad path")?.to_string_lossy().into_owned();
            // A leading dot keeps Unity from importing it.
            let temp = file.with_file_name(format!(".{name}.csunitymcp.tmp"));
            let mut done = std::fs::write(&temp, after).and_then(|_| std::fs::rename(&temp, &file));
            // Other programs, such as virus scanners, hold new files briefly.
            for _ in 0..20 {
                if done.is_ok() || !temp.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
                done = std::fs::rename(&temp, &file);
            }
            if let Err(e) = done {
                let _ = std::fs::remove_file(&temp);
                return Err(format!("cannot write {path}: {e}. Nothing was changed."));
            }
            Ok("The project is not open in Unity; the file was written directly.".into())
        }
    }
}

/// One file of a change; None: it did not exist.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub path: String,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}

/// Copies of changed files, kept outside the project so changes can be undone.
pub struct History {
    dir: PathBuf,
}

impl History {
    pub fn new(root: &Path) -> Self {
        History { dir: unity::data_dir().join("changes").join(unity::project_key(root)) }
    }

    fn numbers(&self) -> Vec<usize> {
        let list = std::fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let mut n: Vec<usize> = list.filter_map(|e| e.file_name().to_str()?.strip_suffix(".path")?.parse().ok()).collect();
        n.sort_unstable();
        n
    }

    pub fn add(&self, path: &str, before: &[u8], after: &[u8]) -> Result<usize, String> {
        let all = self.numbers();
        let n = all.last().map_or(1, |n| n + 1);
        let save = |ext: &str, b: &[u8]| std::fs::write(self.dir.join(format!("{n}.{ext}")), b);
        std::fs::create_dir_all(&self.dir)
            .and_then(|_| save("before", before))
            .and_then(|_| save("after", after))
            .and_then(|_| save("path", path.as_bytes()))
            .map_err(|e| format!("cannot keep a copy for undo, so nothing was written: {e}"))?;
        self.limit();
        Ok(n)
    }

    /// Several files that were changed together, by C# code.
    pub fn add_all(&self, items: &[Item]) -> Result<usize, String> {
        let n = self.numbers().last().map_or(1, |n| n + 1);
        let dir = self.group(n);
        let save = |name: String, b: &Option<Vec<u8>>| b.as_ref().map_or(Ok(()), |b| std::fs::write(dir.join(name), b));
        let paths: Vec<&str> = items.iter().map(|i| i.path.as_str()).collect();
        std::fs::create_dir_all(&dir)
            .and_then(|_| items.iter().enumerate().try_for_each(|(k, i)| save(format!("{k}.before"), &i.before).and_then(|_| save(format!("{k}.after"), &i.after))))
            .and_then(|_| std::fs::write(self.dir.join(format!("{n}.path")), paths.join("\n")))
            .map_err(|e| format!("cannot keep copies for undo: {e}"))?;
        self.limit();
        Ok(n)
    }

    fn group(&self, n: usize) -> PathBuf {
        self.dir.join(format!("{n}.files"))
    }

    /// The files of a change by C# code; None for a change by change_apply.
    pub fn get_all(&self, n: Option<usize>) -> Result<Option<(usize, Vec<Item>)>, String> {
        let n = n.or(self.numbers().last().copied()).ok_or("No change has been made to this project yet.")?;
        let dir = self.group(n);
        if !dir.is_dir() {
            return Ok(None);
        }
        let paths = std::fs::read_to_string(self.dir.join(format!("{n}.path"))).map_err(|_| format!("There is no change {n} to undo."))?;
        let read = |k: usize, ext: &str| std::fs::read(dir.join(format!("{k}.{ext}"))).ok();
        Ok(Some((n, paths.split('\n').enumerate().map(|(k, p)| Item { path: p.into(), before: read(k, "before"), after: read(k, "after") }).collect())))
    }

    /// Drops the oldest copies.
    fn limit(&self) {
        let mut size = 0;
        for (i, old) in self.numbers().iter().rev().enumerate() {
            let len = |ext: &str| std::fs::metadata(self.dir.join(format!("{old}.{ext}"))).map_or(0, |m| m.len());
            size += len("before") + len("after");
            size += std::fs::read_dir(self.group(*old)).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum::<u64>();
            if i >= 200 || (i > 0 && size > 50 << 20) {
                self.remove(*old);
            }
        }
    }

    pub fn copy_of(&self, n: usize) -> PathBuf {
        self.dir.join(format!("{n}.before"))
    }

    pub fn remove(&self, n: usize) {
        for ext in ["path", "before", "after"] {
            let _ = std::fs::remove_file(self.dir.join(format!("{n}.{ext}")));
        }
        let _ = std::fs::remove_dir_all(self.group(n));
    }

    /// (number, path, before, after)
    pub fn get(&self, n: Option<usize>) -> Result<(usize, String, Vec<u8>, Vec<u8>), String> {
        let n = n.or(self.numbers().last().copied()).ok_or("No change has been made to this project yet.")?;
        let read = |ext: &str| std::fs::read(self.dir.join(format!("{n}.{ext}"))).map_err(|_| format!("There is no change {n} to undo."));
        Ok((n, String::from_utf8_lossy(&read("path")?).into_owned(), read("before")?, read("after")?))
    }
}

/// What differs, one line per place.
pub fn differences(old: &[u8], new: &[u8]) -> Vec<String> {
    let (old, new) = (String::from_utf8_lossy(old), String::from_utf8_lossy(new));
    let diff = similar::TextDiff::from_lines(old.as_ref(), new.as_ref());
    let mut out = vec![];
    for op in diff.ops().iter().filter(|o| o.tag() != similar::DiffTag::Equal) {
        let side = |tag| {
            let all: Vec<&str> = diff.iter_changes(op).filter(|c| c.tag() == tag).map(|c| c.value().trim()).collect();
            if all.is_empty() { "(nothing)".to_string() } else { all.join(" / ") }
        };
        out.push(format!("line {}: {} -> {}", op.old_range().start + 1, side(similar::ChangeTag::Delete), side(similar::ChangeTag::Insert)));
    }
    out
}

/// Claude Code shows only the first three lines of a question, so what changes
/// has to fit in there. Whatever does not fit is counted.
pub fn question(title: &str, items: &[String]) -> String {
    const ROOM: usize = 240;
    let mut out = title.to_string();
    let Some((first, rest)) = items.split_first() else { return out };
    let _ = write!(out, "\n{}", short(first, ROOM));
    let mut line = String::new();
    for (i, item) in rest.iter().enumerate() {
        let item = short(item, ROOM);
        if i > 0 && line.chars().count() + item.chars().count() > ROOM {
            line = format!("AND {} MORE not shown here, see the preview | {line}", rest.len() - i);
            break;
        }
        if i > 0 {
            line.push_str(" | ");
        }
        line.push_str(&item);
    }
    if !line.is_empty() {
        let _ = write!(out, "\n{line}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rayon::prelude::*;

    /// Plans changes in memory all over a real project. Every plan checks itself
    /// against a full reload, so a wrong byte shows up here. Writes nothing.
    #[test]
    fn questions_fit_in_three_lines() {
        let many: Vec<String> = (0..50).map(|i| format!("P / Holder.arr[{i}]: 1 -> 2")).collect();
        assert_eq!(question("Write?", &many[..1]), "Write?\nP / Holder.arr[0]: 1 -> 2");
        assert_eq!(question("Write?", &many[..3]).lines().last(), Some("P / Holder.arr[1]: 1 -> 2 | P / Holder.arr[2]: 1 -> 2"));
        let all = question("Write?", &many);
        assert_eq!(all.lines().count(), 3);
        let shown = all.matches("Holder").count();
        assert!(all.contains(&format!("AND {} MORE", 50 - shown)), "{all}");
        assert_eq!(differences(b"a\n  n: 50\nb\n", b"a\n  n: 22\nb\n"), ["line 2: n: 50 -> n: 22"]);
    }

    /// Cell.prefab is placed in Row.prefab, and that in Shop.unity. The last two
    /// override values of the cell.
    #[test]
    fn overrides_are_listed_traced_and_removed() {
        let dir = std::env::temp_dir().join(format!("csum-drop-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Assets")).unwrap();
        let w = |n: &str, guid: u32, s: &str| {
            std::fs::write(dir.join("Assets").join(n), format!("%YAML 1.1\n%TAG !u! tag:unity3d.com,2011:\n{s}")).unwrap();
            std::fs::write(dir.join("Assets").join(format!("{n}.meta")), format!("fileFormatVersion: 2\nguid: {guid:032x}\n")).unwrap();
        };
        let own = |target: i64, guid: u32, path: &str, value: &str| {
            format!("    - target: {{fileID: {target}, guid: {guid:032x},\n        type: 3}}\n      propertyPath: {path}\n      value: {value}\n      objectReference: {{fileID: 0}}\n")
        };
        let place = |id: u32, parent: u32, guid: u32, mods: &str| {
            format!("--- !u!1001 &{id}\nPrefabInstance:\n  m_Modification:\n    m_TransformParent: {{fileID: {parent}}}\n    m_Modifications:\n{mods}    m_RemovedComponents: []\n  m_SourcePrefab: {{fileID: 100100000, guid: {guid:032x}, type: 3}}\n")
        };
        w("Cell.prefab", 1, "--- !u!1 &10\nGameObject:\n  m_Component:\n  - component: {fileID: 11}\n  - component: {fileID: 12}\n  m_Name: Cell\n  m_IsActive: 1\n--- !u!224 &11\nRectTransform:\n  m_GameObject: {fileID: 10}\n  m_Children: []\n  m_Father: {fileID: 0}\n  m_AnchorMin: {x: 0, y: 0.6}\n  m_AnchorMax: {x: 1, y: 0.9}\n--- !u!114 &12\nMonoBehaviour:\n  m_GameObject: {fileID: 10}\n  m_Script: {fileID: 11500000, guid: 00000000000000000000000000000009, type: 3}\n  m_EditorClassIdentifier: Game::Shelf\n  count: 3\n  other: {fileID: 11}\n  tags:\n  - a\n  - b\n  - c\n");
        w("Row.prefab", 2, &("--- !u!1 &20\nGameObject:\n  m_Component:\n  - component: {fileID: 21}\n  m_Name: Row\n  m_IsActive: 1\n--- !u!224 &21\nRectTransform:\n  m_GameObject: {fileID: 20}\n  m_Children:\n  - {fileID: 111}\n  m_Father: {fileID: 0}\n".to_string()
            + &place(100, 21, 1, &own(12, 1, "count", "5"))
            + "--- !u!224 &111 stripped\nRectTransform:\n  m_CorrespondingSourceObject: {fileID: 11, guid: 00000000000000000000000000000001, type: 3}\n  m_PrefabInstance: {fileID: 100}\n"));
        // Ids of the cell's parts in Row.prefab.
        let (rect, shelf) = (11 ^ 100, 12 ^ 100);
        let mods = [
            own(shelf, 2, "tags.Array.size", "4"),
            own(shelf, 2, "'tags.Array.data[1]'", "'two\n\n        words'"),
            own(shelf, 2, "'tags.Array.data[3]'", "d"),
            own(shelf, 2, "other", ""),
            own(rect, 2, "m_AnchorMin.y", "0"),
            own(rect, 2, "m_AnchorMax.y", "0"),
        ];
        w("Shop.unity", 3, &place(300, 0, 2, &mods.concat()));
        let mut index = Index::new(dir.clone());
        index.refresh();
        let scene = "Assets/Shop.unity";
        let list = crate::query::overridden(&index, scene, None, None, None).unwrap();
        assert!(list.starts_with("Assets/Shop.unity overrides 6 values on 1 objects."), "{list}");
        for line in ["Row (&312), placed from Assets/Row.prefab:\n  /Cell (&", "    RectTransform.m_AnchorMin.y: 0  source: 0.6\n", "Shelf.tags (number of entries): 4  source: 3", "Shelf.tags[1]: \"two\\nwords\"  source: b", "Shelf.tags[3]: d  source: nothing stored", "Shelf.other: none  source: -> Row/Cell (RectTransform)"] {
            assert!(list.contains(line), "{line}\n{list}");
        }
        let one = |field: &str| crate::query::values(&index, scene, Some("Cell"), None, Some(field), 10).unwrap();
        assert!(one("count").ends_with("  count: 5\n    in Assets/Row.prefab: 5, overridden there\n    in Assets/Cell.prefab: 3\n"), "{}", one("count"));
        assert!(one("anchorMin").ends_with("  anchorMin: (x 0, y 0), overridden in this file\n    in Assets/Cell.prefab: (x 0, y 0.6)\n"), "{}", one("anchorMin"));
        let all = crate::query::values(&index, scene, Some("Cell"), None, None, 2).unwrap();
        for line in ["m_AnchorMax: (x 1, y 0) * source: (x 1, y 0.9)", "tags: (4 items) * source: 3 items", "2 more items, some of them overridden in this file"] {
            assert!(all.contains(line), "{line}\n{all}");
        }
        // What the add-on finds in a running game leads to the same places.
        let cause = |object: &str, now: &str| crate::query::behind(&index, &[format!("{scene}\t{object}\tRectTransform\tm_AnchorMax={now}")]);
        let told = cause("Row/Cell", "1 0");
        let ends = "  m_AnchorMax: (x 1, y 0), overridden in this file\n    in Assets/Cell.prefab: (x 1, y 0.9)\nchange_preview with drop_override=true gives an overridden value back to the nested prefab.\n";
        assert!(told.starts_with("Stored in Assets/Shop.unity / Row/Cell (&") && told.ends_with(ends), "{told}");
        let told = cause("Row/Cell", "1 0.5");
        assert!(told.contains("    BUT NOW it is (1, 0.5): it was changed"), "{told}");
        let told = cause("Board/Cell(Clone)", "1 0.9");
        assert_eq!(told, "Stored in Assets/Cell.prefab / Cell (&10), RectTransform:\n  m_AnchorMax: (x 1, y 0.9)\n");
        for (object, why) in [("Row/Other", "Row/Other is not in Assets/Shop.unity under this name"), ("Board/New(Clone)/Icon", "no prefab is called New")] {
            let told = cause(object, "1 0");
            assert!(told.starts_with("Not found in a file: ") && told.contains(why), "{told}");
        }
        assert!(crate::query::behind(&index, &["\tRow/Cell\tRectTransform\tm_AnchorMax=1 0".into()]).contains("made by the game"));
        let drop = |parts: &[(&str, &str)]| {
            let changes: Vec<Change> = parts.iter().map(|(c, f)| Change { object: Some("Cell".into()), component: Some(c.to_string()), field: f.to_string(), value: None }).collect();
            plan(&index, scene, &changes).map(|p| (String::from_utf8(p.after).unwrap(), p.items.join("\n")))
        };
        let before = std::fs::read_to_string(dir.join(scene)).unwrap();
        let (after, said) = drop(&[("RectTransform", "anchorMin")]).unwrap();
        assert_eq!(after, before.replace(&mods[4], ""));
        assert!(said.starts_with("Row/Cell / RectTransform.m_AnchorMin: y 0 -> 0.6  (override removed"), "{said}");
        let (after, said) = drop(&[("Shelf", "tags")]).unwrap();
        assert_eq!(after, before.replace(&mods[..3].concat(), ""));
        assert!(said.contains("tags: number of entries 4 -> 3, [1] two\\nwords -> b, [3] d -> gone"), "{said}");
        let (after, _) = drop(&[("Shelf", "tags"), ("Shelf", "other"), ("RectTransform", "m_AnchorMin"), ("RectTransform", "m_AnchorMax")]).unwrap();
        assert_eq!(after, before.replace(&format!("\n{}", mods.concat()), " []\n"));
        for (field, why) in [("tags[3]", "Give back the whole list: tags"), ("tags.Array.size", "Give back the whole list: tags"), ("count", "does not override count of this Shelf. It gets its value from Assets/Row.prefab"), ("nothing", "no stored field")] {
            let e = drop(&[("Shelf", field)]).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn whole_colours_and_vectors_are_taken_apart() {
        let map = |l: &[(&str, &str)]| Node::Map(l.iter().map(|(k, v)| (k.to_string(), Node::scalar(*v))).collect());
        let colour = map(&[("r", "1"), ("g", "1"), ("b", "1"), ("a", "0.5")]);
        let show = |n: &Node, v: Value| parts("c", n, &v).map(|p| p.map(|p| p.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" ")));
        let ok = |n: &Node, v: Value| show(n, v).unwrap().unwrap();
        assert_eq!(ok(&colour, "#FF8000".into()), "c.r=1.0 c.g=0.5019608 c.b=0.0");
        assert_eq!(ok(&colour, "#ff800000".into()), "c.r=1.0 c.g=0.5019608 c.b=0.0 c.a=0.0");
        assert_eq!(ok(&colour, serde_json::json!([1, 0, 0.25, 1])), "c.r=1 c.g=0 c.b=0.25 c.a=1");
        let packed = map(&[("serializedVersion", "2"), ("rgba", "2164260863")]);
        assert_eq!(ok(&packed, "#010203".into()), format!("c.rgba={}", 0x80030201u32));
        let two = Node::Map(vec![("top".into(), colour.clone()), ("size".into(), map(&[("x", "1"), ("y", "2")]))]);
        assert_eq!(ok(&two, serde_json::json!({"size": {"y": 3}, "top": "#000000"})), "c.size.y=3 c.top.r=0.0 c.top.g=0.0 c.top.b=0.0");
        for v in [serde_json::json!([1, 2]), "red".into(), serde_json::json!({}), serde_json::json!({"q": 1})] {
            assert!(show(&colour, v).is_err());
        }
        assert_eq!(show(&colour, 1.into()), Ok(None));
        assert_eq!(show(&map(&[("fileID", "0")]), serde_json::json!({"asset": "x"})), Ok(None));
    }

    #[test]
    #[ignore]
    fn plan_everywhere() {
        let root = PathBuf::from(std::env::var("CSUM_PROJECT").unwrap());
        let mut index = Index::new(root.clone());
        index.refresh();
        let mut files: Vec<&String> = index.files.keys().filter(|p| p.starts_with("Assets/") && is_scanned(p)).collect();
        files.sort();
        let step = std::env::var("CSUM_STEP").map_or(1, |s| s.parse().unwrap());
        let begun = std::time::Instant::now();
        let all: Vec<(String, String)> = files
            .par_iter()
            .step_by(step)
            .flat_map_iter(|p| {
                let mut out = vec![];
                let Ok(l) = Loader::new(&index).load(p) else { return out };
                let src = std::fs::read(root.join(p)).unwrap();
                let gap = (l.objects.len() / 6).max(1);
                for o in l.objects.iter().step_by(gap).filter(|_| begun.elapsed().as_secs() < 50) {
                    let mut leaves = vec![];
                    collect(&o.data, String::new(), &mut leaves);
                    let gap = (leaves.len() / 5).max(1);
                    for (field, v) in leaves.into_iter().step_by(gap) {
                        let how = if o.origin.is_some() { "nested" } else { "own" };
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| by_id(&index, p, &src, o.id, &field, v.clone())));
                        let r = match r {
                            Ok(Ok(_)) => format!("{how} ok"),
                            Ok(Err(e)) if e == "same" => continue,
                            Ok(Err(e)) => format!("{how} {}", e.replace(&field, "<field>")),
                            Err(_) => "PANIC".into(),
                        };
                        out.push((r, format!("{p} &{} {} {field} = {v}", o.id, o.kind)));
                    }
                }
                out
            })
            .collect();
        tally(&all, begun);
    }

    /// How often each outcome came up, with one example.
    fn tally(all: &[(String, String)], begun: std::time::Instant) {
        let mut by: HashMap<&str, Vec<&str>> = HashMap::new();
        for (r, w) in all {
            by.entry(r).or_default().push(w);
        }
        let mut by: Vec<_> = by.into_iter().collect();
        by.sort_by_key(|b| std::cmp::Reverse(b.1.len()));
        println!("{} plans in {:?}", all.len(), begun.elapsed());
        for (r, w) in by.iter().take(60) {
            println!("{:6} {}\n         {}", w.len(), short(r, 260), short(w[0], 200));
        }
    }

    /// Removes every override of a real project in memory, one at a time, with
    /// the group and the list it is in. Writes nothing into the project.
    /// With CSUM_OUT=<folder> the results for CSUM_FILE=<asset> are kept there,
    /// to be compared with what Unity makes of the same.
    #[test]
    #[ignore]
    fn drop_everywhere() {
        let root = PathBuf::from(std::env::var("CSUM_PROJECT").unwrap());
        let (keep, only) = (std::env::var("CSUM_OUT").ok(), std::env::var("CSUM_FILE").ok());
        let mut index = Index::new(root.clone());
        index.refresh();
        let mut files: Vec<&String> = index.files.keys().filter(|p| p.starts_with("Assets/") && holds_objects(p) && only.as_ref().is_none_or(|o| o == *p)).collect();
        files.sort();
        let step = std::env::var("CSUM_STEP").map_or(1, |s| s.parse().unwrap());
        let begun = std::time::Instant::now();
        let list = std::sync::Mutex::new(vec![]);
        let all: Vec<(String, String)> = files
            .par_iter()
            .flat_map_iter(|p| {
                let mut out = vec![];
                let Ok(l) = Loader::new(&index).load(p) else { return out };
                let src = std::fs::read(root.join(p)).unwrap();
                let paths = l.paths();
                for o in &l.objects {
                    let mut fields: Vec<String> = vec![];
                    for c in &o.overrides {
                        let group = c.path.rsplit_once('.').map(|g| g.0).filter(|g| !g.ends_with(".Array"));
                        let list = c.path.split_once(".Array.").map(|g| g.0);
                        for f in [Some(c.path.as_str()), group, list].into_iter().flatten().filter(|f| !f.starts_with("managedReferences")) {
                            if !fields.iter().any(|g| g == f) {
                                fields.push(f.to_string());
                            }
                        }
                    }
                    for f in fields.into_iter().step_by(step).take_while(|_| begun.elapsed().as_secs() < 50) {
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| give_back(&index, p, &src, &l, o, &f)));
                        let said = match &r {
                            Ok(Ok(_)) => "ok".into(),
                            Ok(Err(e)) => e.replace(&f, "<field>").replace(p.as_str(), "<file>"),
                            Err(_) => "PANIC".into(),
                        };
                        if let (Some(dir), Ok(Ok((bytes, _)))) = (&keep, &r) {
                            let mut list = list.lock().unwrap();
                            std::fs::write(format!("{dir}/{}.txt", list.len()), bytes).unwrap();
                            let go = if o.class == 1 { o.id } else { o.data.local_id("m_GameObject") };
                            list.push(format!("{}\t{}\t{f}", paths[&go], if o.class == 1 { "GameObject".into() } else { type_name(&index, o) }));
                        }
                        out.push((said, format!("{p} &{} {} {f}", o.id, o.kind)));
                    }
                }
                out
            })
            .collect();
        if let Some(dir) = keep {
            std::fs::write(format!("{dir}/list.txt"), list.into_inner().unwrap().join("\n")).unwrap();
        }
        tally(&all, begun);
    }

    fn collect(n: &Node, at: String, out: &mut Vec<(String, Value)>) {
        if let Some(r) = n.as_ref() {
            if r.file_id != 0 {
                out.push((at, Value::Null));
            }
            return;
        }
        match n {
            Node::Scalar(s) => out.push(match s.text.parse::<f64>() {
                Ok(_) if s.text == "0" || s.text == "1" => (at, Value::from((s.text == "0") as u8)),
                Ok(_) => (at, Value::from(3)),
                Err(_) => (at, Value::from("a: \u{e01}\n #b")),
            }),
            Node::Map(m) => m.iter().for_each(|(k, v)| collect(v, if at.is_empty() { k.clone() } else { format!("{at}.{k}") }, out)),
            Node::Seq(v) => v.iter().take(3).enumerate().for_each(|(i, v)| collect(v, format!("{at}[{i}]"), out)),
        }
    }

    fn by_id(index: &Index, path: &str, src: &[u8], id: i64, field: &str, value: Value) -> Result<(), String> {
        let l = load(index, path, src)?;
        let o = l.object(id).ok_or("gone")?;
        let (next, _, _) = change(index, path, src, &l, o, field, &value)?;
        if next == src { Err("same".into()) } else { Ok(()) }
    }
}
