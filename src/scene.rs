//! Loads a prefab or scene as Unity would show it: nested prefabs expanded and
//! overrides applied. Anything that cannot be merged is recorded in `notes`.

use crate::index::{extension, parse_guid, Index};
use crate::yaml::{self, Node};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

#[derive(Debug, Clone)]
pub struct Object {
    pub id: i64,
    pub class: u32,
    pub kind: String,
    pub data: Node,
    /// Prefab this object comes from, when it is not defined in the file itself.
    pub from: Option<Rc<str>>,
    /// Values changed by the outermost file.
    pub overrides: Vec<Override>,
    /// Stand-in for an object whose real contents cannot be read.
    pub unreadable: bool,
    /// Prefab instance in this file that brings the object in, and the object's
    /// id in the prefab it places.
    pub origin: Option<(i64, i64)>,
    /// The id was made up here, because the usual one was already taken.
    pub invented: bool,
}

/// A value that a file changes on an object of a prefab it places.
#[derive(Debug, Clone)]
pub struct Override {
    /// Spelled as in the file, such as rewards.Array.data[2].amount.
    pub path: String,
    /// What the placed prefab holds there. None: it stores nothing there.
    pub source: Option<Node>,
}

#[derive(Debug, Clone, Default)]
pub struct Loaded {
    pub path: String,
    pub objects: Vec<Object>,
    pub notes: Vec<String>,
    /// Source prefab when the file is a variant.
    pub variant_of: Option<String>,
    /// Prefab instances in this file, and the prefab each one places.
    pub places: HashMap<i64, String>,
    pub pos: HashMap<i64, usize>,
    pub children: HashMap<i64, Vec<i64>>,
    pub components: HashMap<i64, Vec<i64>>,
    pub roots: Vec<i64>,
}

pub struct Loader<'a> {
    pub index: &'a Index,
    cache: HashMap<String, Rc<Loaded>>,
    open: Vec<String>,
    /// Contents to use instead of the file on disk.
    pub instead: Option<(String, Vec<u8>)>,
}

const TRANSFORM: u32 = 4;
const RECT_TRANSFORM: u32 = 224;
const SCENE_ROOTS: u32 = 1660057539;

fn is_transform(class: u32) -> bool {
    class == TRANSFORM || class == RECT_TRANSFORM
}

/// Id of a nested prefab's object inside the prefab that contains it. Holds for
/// all 428 stripped entries checked (see SOURCES.md).
pub fn nested_id(source: i64, instance: i64) -> i64 {
    (source ^ instance) & i64::MAX
}

fn reference(id: i64) -> Node {
    Node::Map(vec![("fileID".into(), Node::scalar(id.to_string()))])
}

impl<'a> Loader<'a> {
    pub fn new(index: &'a Index) -> Self {
        Loader { index, cache: HashMap::new(), open: vec![], instead: None }
    }

    pub fn load(&mut self, path: &str) -> Result<Rc<Loaded>, String> {
        if let Some(l) = self.cache.get(path) {
            return Ok(l.clone());
        }
        if self.open.iter().any(|p| p == path) {
            return Err(format!("{path} contains itself"));
        }
        self.open.push(path.to_string());
        let r = self.build(path);
        self.open.pop();
        let l = Rc::new(r?);
        self.cache.insert(path.to_string(), l.clone());
        Ok(l)
    }

    /// The object in each prefab it comes from: first the one that was placed,
    /// last the one that stores the object itself.
    pub fn levels(&mut self, l: &Loaded, o: &Object) -> Vec<(Rc<Loaded>, i64)> {
        let below = |l: &Loaded, o: &Object| o.origin.and_then(|(i, id)| Some((l.places.get(&i)?.clone(), id)));
        let mut out = vec![];
        let mut next = below(l, o);
        while let Some((path, id)) = next {
            let Ok(l) = self.load(&path) else { break };
            next = l.object(id).and_then(|o| below(&l, o));
            out.push((l, id));
        }
        out
    }

    fn build(&mut self, path: &str) -> Result<Loaded, String> {
        let src = match &self.instead {
            Some((p, bytes)) if p == path => bytes.clone(),
            _ => std::fs::read(self.index.root.join(path)).map_err(|e| format!("cannot open {path}: {e}"))?,
        };
        if !yaml::is_text_asset(&src) {
            return Err(format!("{path} is not saved as Unity text, so it cannot be read without Unity"));
        }
        let fail = |e: yaml::ParseError| format!("{path}, {e}");
        let mut out = Loaded { path: path.to_string(), ..Default::default() };
        let mut stripped: Vec<Object> = vec![];
        let mut instances = vec![];
        for s in yaml::sections(&src).map_err(fail)? {
            let (kind, data) = yaml::parse_section(&src, &s).map_err(fail)?;
            let o = Object {
                id: s.id,
                class: s.class,
                kind,
                data,
                from: None,
                overrides: vec![],
                unreadable: false,
                origin: None,
                invented: false,
            };
            if s.stripped {
                stripped.push(o);
            } else if s.class == 1001 {
                if o.kind == "PrefabInstance" {
                    instances.push(o);
                } else if o.data.get("m_ParentPrefab").and_then(Node::as_ref).is_some_and(|r| r.guid.is_some()) {
                    out.notes.push("holds a prefab placed by a Unity version before 2018.3; it is not expanded".into());
                }
            } else {
                out.objects.push(o);
            }
        }
        // (instance, id in source) -> id in this file
        let mut alias: HashMap<(i64, i64), i64> = HashMap::new();
        for o in &stripped {
            alias.insert((o.data.local_id("m_PrefabInstance"), o.data.local_id("m_CorrespondingSourceObject")), o.id);
        }
        let mut placed: HashSet<i64> = HashSet::new();
        let mut used: HashSet<i64> = out.objects.iter().chain(&stripped).chain(&instances).map(|o| o.id).collect();
        for inst in &instances {
            let modification = inst.data.get("m_Modification");
            let parent = modification.map_or(0, |m| m.local_id("m_TransformParent"));
            if parent == 0 && extension(path) == "prefab" && instances.len() >= 1 && out.variant_of.is_none() {
                out.variant_of = self.source_path(inst).map(str::to_string);
            }
            self.place(inst, parent, &alias, &mut out, &mut placed, &mut used);
        }
        // Stripped objects whose instance could not be expanded still exist.
        for mut o in stripped {
            if placed.contains(&o.id) {
                continue;
            }
            let inst = o.data.local_id("m_PrefabInstance");
            let Some(owner) = instances.iter().find(|i| i.id == inst) else { continue };
            let expanded = self.source_path(owner).is_some_and(|p| extension(p) == "prefab" && self.cache.contains_key(p));
            if expanded {
                continue; // The source prefab no longer has this object.
            }
            o.unreadable = true;
            o.from = self.source_path(owner).map(Rc::from);
            out.objects.push(o);
        }
        out.link();
        // Unity names the root of a prefab after its file, whatever is stored.
        if let ("prefab", [root]) = (extension(path).as_str(), &out.roots[..]) {
            let stem = path.rsplit('/').next().and_then(|n| n.rsplit_once('.')).map_or(path, |n| n.0);
            let i = out.pos[root];
            set_key(&mut out.objects[i].data, "m_Name", Node::scalar(stem));
        }
        Ok(out)
    }

    fn source_path(&self, inst: &Object) -> Option<&'a str> {
        let r = inst.data.get("m_SourcePrefab")?.as_ref()?;
        self.index.path_of(parse_guid(r.guid?.as_bytes())?)
    }

    fn place(
        &mut self,
        inst: &Object,
        parent: i64,
        alias: &HashMap<(i64, i64), i64>,
        out: &mut Loaded,
        placed: &mut HashSet<i64>,
        used: &mut HashSet<i64>,
    ) {
        let empty = Node::Map(vec![]);
        let modification = inst.data.get("m_Modification").unwrap_or(&empty);
        let mods = modification.get("m_Modifications").map_or(&[][..], Node::items);
        let given_name = mods
            .iter()
            .find(|m| m.str("propertyPath") == Some("m_Name"))
            .and_then(|m| m.str("value"))
            .unwrap_or("(unnamed)");
        let guid = inst.data.get("m_SourcePrefab").and_then(Node::as_ref).and_then(|r| r.guid).unwrap_or("none");
        let source = match self.source_path(inst) {
            None => Err(format!("source prefab {guid} was not found")),
            Some(p) if extension(p) != "prefab" => Err(format!("its contents come from {p}, which only Unity can read")),
            Some(p) if !p.starts_with("Assets/") && !self.index.files.contains_key(p) => {
                Err(format!("its contents come from the package file {p}"))
            }
            Some(p) => self.load(p),
        };
        let source = match source {
            Ok(s) => s,
            Err(why) => {
                out.notes.push(format!("\"{given_name}\" could not be merged: {why}"));
                // Keep it visible in the outline as one object.
                let transform = nested_id(inst.id, 1);
                let made = |id, class, kind: &str, data| Object {
                    id,
                    class,
                    kind: kind.into(),
                    data,
                    from: self.source_path(inst).map(Rc::from),
                    overrides: vec![],
                    unreadable: true,
                    origin: None,
                    invented: false,
                };
                out.objects.push(made(inst.id, 1, "GameObject", Node::Map(vec![("m_Name".into(), Node::scalar(given_name))])));
                out.objects.push(made(
                    transform,
                    TRANSFORM,
                    "Transform",
                    Node::Map(vec![("m_GameObject".into(), reference(inst.id)), ("m_Father".into(), reference(parent))]),
                ));
                return;
            }
        };
        for n in &source.notes {
            let n = format!("in {}: {n}", source.path);
            if !out.notes.contains(&n) {
                out.notes.push(n);
            }
        }
        let removed = |key: &str| -> HashSet<i64> {
            let list = modification.get(key).map_or(&[][..], Node::items);
            list.iter().filter_map(Node::as_ref).map(|r| r.file_id).collect()
        };
        let mut skip = removed("m_RemovedComponents");
        for go in removed("m_RemovedGameObjects") {
            source.collect(go, &mut skip);
        }
        // A computed id can equal that of an unrelated object, for instance after
        // a copy was unpacked. Unity keeps both, so the computed one gives way.
        let mut ids: HashMap<i64, i64> = HashMap::new();
        let mut invented: HashSet<i64> = HashSet::new();
        for o in &source.objects {
            let id = alias.get(&(inst.id, o.id)).copied().unwrap_or_else(|| {
                let mut id = nested_id(o.id, inst.id);
                while !used.insert(id) {
                    invented.insert(o.id);
                    id = id.wrapping_mul(6364136223846793005).wrapping_add(1) & i64::MAX;
                }
                id
            });
            ids.insert(o.id, id);
        }
        out.places.insert(inst.id, source.path.clone());
        let map = |id: i64| ids[&id];
        let here = |id: i64| source.pos.contains_key(&id).then(|| map(id));
        let label: Rc<str> = source.path.as_str().into();
        let mut copy: BTreeMap<usize, Object> = BTreeMap::new();
        for (i, o) in source.objects.iter().enumerate() {
            if skip.contains(&o.id) {
                continue;
            }
            let mut o = o.clone();
            remap(&mut o.data, &here);
            o.origin = Some((inst.id, o.id));
            o.invented |= invented.contains(&o.id);
            o.id = map(o.id);
            o.from.get_or_insert_with(|| label.clone());
            o.overrides.clear();
            if is_transform(o.class) && o.data.local_id("m_Father") == 0 {
                set_key(&mut o.data, "m_Father", reference(parent));
            }
            copy.insert(i, o);
        }
        let mut unused = 0;
        let mut failed: Vec<String> = vec![];
        for m in mods {
            let (Some(target), Some(path)) = (m.get("target").and_then(Node::as_ref), m.str("propertyPath")) else {
                continue;
            };
            let at = source.pos.get(&target.file_id);
            let Some((i, o)) = at.and_then(|i| Some((*i, copy.get_mut(i)?))) else {
                unused += 1;
                continue;
            };
            let object = m.get("objectReference").filter(|r| r.as_ref().is_some_and(|r| r.file_id != 0));
            let value = m.get("value").cloned().unwrap_or(Node::scalar(""));
            if o.unreadable {
                failed.push(format!("{path} on an object that cannot be read"));
            } else if set_property(&mut o.data, path, value, object.cloned()) {
                let mut before = stored(&source.objects[i].data, path);
                before.iter_mut().for_each(|n| remap(n, &here));
                o.overrides.push(Override { path: path.to_string(), source: before });
            } else {
                failed.push(format!("{}.{path}", o.kind));
            }
        }
        if unused > 0 {
            out.notes.push(format!(
                "\"{given_name}\": {unused} override(s) point at objects {} no longer has; Unity ignores them too",
                source.path
            ));
        }
        if !failed.is_empty() {
            let more = if failed.len() > 3 { format!(" and {} more", failed.len() - 3) } else { String::new() };
            failed.truncate(3);
            out.notes.push(format!("\"{given_name}\": override not applied: {}{more}", failed.join(", ")));
        }
        // Things this file adds inside the placed prefab, at their stated position.
        for (list, key) in [("m_AddedGameObjects", "m_Children"), ("m_AddedComponents", "m_Component")] {
            for add in modification.get(list).map_or(&[][..], Node::items) {
                let target = add.local_id("targetCorrespondingSourceObject");
                let added = reference(add.local_id("addedObject"));
                let Some(o) = source.pos.get(&target).and_then(|i| copy.get_mut(i)) else { continue };
                let entry = if key == "m_Component" { Node::Map(vec![("component".into(), added)]) } else { added };
                if !matches!(o.data.get(key), Some(Node::Seq(_))) {
                    set_key(&mut o.data, key, Node::Seq(vec![]));
                }
                if let Some(Node::Seq(v)) = o.data.get_mut(key) {
                    let at = add.str("insertIndex").and_then(|i| i.parse::<usize>().ok()).unwrap_or(v.len());
                    v.insert(at.min(v.len()), entry);
                }
            }
        }
        placed.extend(copy.values().map(|o| o.id));
        out.objects.extend(copy.into_values());
    }
}

/// Rewrites references inside the same file.
fn remap(n: &mut Node, to: &dyn Fn(i64) -> Option<i64>) {
    let new = match n.as_ref() {
        Some(r) if r.guid.is_none() => to(r.file_id),
        Some(_) => return,
        None => None,
    };
    if let Some(id) = new {
        *n = reference(id);
        return;
    }
    match n {
        Node::Map(m) => m.iter_mut().for_each(|(_, v)| remap(v, to)),
        Node::Seq(v) => v.iter_mut().for_each(|v| remap(v, to)),
        Node::Scalar(_) => {}
    }
}

fn set_key(n: &mut Node, key: &str, value: Node) {
    if let Some(v) = n.get_mut(key) {
        *v = value;
    } else if let Node::Map(m) = n {
        m.push((key.to_string(), value));
    }
}

/// Whether an override path is this field or lies in it.
pub fn within(path: &str, field: &str) -> bool {
    path.strip_prefix(field).is_some_and(|r| r.is_empty() || r.starts_with('.'))
}

/// The value an override path stands for, without that override.
pub fn stored(root: &Node, path: &str) -> Option<Node> {
    if let Some(rest) = path.strip_prefix("managedReferences[") {
        let (rid, rest) = rest.split_once(']')?;
        let all = root.get("references")?.get("RefIds")?;
        let r = all.items().iter().find(|r| r.str("rid") == Some(rid))?;
        return match rest.strip_prefix('.') {
            Some(rest) => stored(r.get("data")?, rest),
            None => r.get("type").cloned(),
        };
    }
    let mut at = root;
    let mut rest = path;
    while !rest.is_empty() {
        if rest == "Array.size" {
            return Some(Node::scalar(at.items().len().to_string()));
        }
        if let Some(r) = rest.strip_prefix("Array.data[") {
            let (i, tail) = r.split_once(']')?;
            at = at.items().get(i.parse::<usize>().ok()?)?;
            rest = tail.strip_prefix('.').unwrap_or(tail);
            continue;
        }
        let (key, tail) = rest.split_once('.').unwrap_or((rest, ""));
        at = at.get(key)?;
        rest = tail;
    }
    Some(at.clone())
}

/// Applies one override. False when the path does not fit the data.
fn set_property(root: &mut Node, path: &str, value: Node, object: Option<Node>) -> bool {
    if let Some(rest) = path.strip_prefix("managedReferences[") {
        let Some((rid, rest)) = rest.split_once(']') else { return false };
        let Some(Node::Seq(all)) = root.get_mut("references").and_then(|r| r.get_mut("RefIds")) else { return false };
        let found = all.iter_mut().find(|r| r.str("rid") == Some(rid));
        let Some(rest) = rest.strip_prefix('.') else {
            // The whole object: value is "<assembly> <namespace.class>".
            let text = value.text().unwrap_or_default().to_string();
            let (asm, name) = text.split_once(' ').unwrap_or(("", &text));
            let (ns, class) = name.rsplit_once('.').unwrap_or(("", name));
            let kind = Node::Map(vec![
                ("class".into(), Node::scalar(class)),
                ("ns".into(), Node::scalar(ns)),
                ("asm".into(), Node::scalar(asm)),
            ]);
            match found {
                Some(r) => set_key(r, "type", kind),
                None => all.push(Node::Map(vec![
                    ("rid".into(), Node::scalar(rid)),
                    ("type".into(), kind),
                    ("data".into(), Node::Map(vec![])),
                ])),
            }
            return true;
        };
        let Some(r) = found else { return false };
        if r.get("data").is_none() {
            set_key(r, "data", Node::Map(vec![]));
        }
        return set_property(r.get_mut("data").unwrap(), rest, value, object);
    }
    let mut at = root;
    let mut rest = path;
    while !rest.is_empty() {
        if matches!(at, Node::Scalar(s) if s.text.is_empty()) {
            *at = if rest.starts_with("Array.") { Node::Seq(vec![]) } else { Node::Map(vec![]) };
        }
        if rest == "Array.size" {
            let (Node::Seq(v), Some(n)) = (at, value.text().and_then(|t| t.parse::<usize>().ok())) else { return false };
            if n > 100_000 {
                return false;
            }
            // Unity fills new slots with a copy of the last element.
            let fill = v.last().cloned().unwrap_or(Node::scalar(""));
            v.resize(n, fill);
            return true;
        }
        if let Some(r) = rest.strip_prefix("Array.data[") {
            let Some((i, tail)) = r.split_once(']') else { return false };
            let (Node::Seq(v), Ok(i)) = (at, i.parse::<usize>()) else { return false };
            let Some(slot) = v.get_mut(i) else { return false };
            at = slot;
            rest = tail.strip_prefix('.').unwrap_or(tail);
            continue;
        }
        let (key, tail) = rest.split_once('.').unwrap_or((rest, ""));
        let Node::Map(m) = at else { return false };
        let i = m.iter().position(|(k, _)| k == key).unwrap_or_else(|| {
            m.push((key.to_string(), Node::scalar("")));
            m.len() - 1
        });
        at = &mut m[i].1;
        rest = tail;
    }
    if let Some(r) = object {
        *at = r;
    } else if at.as_ref().is_some() {
        *at = reference(0);
    } else if at.get("rid").is_some() {
        set_key(at, "rid", value);
    } else if matches!(at, Node::Scalar(_)) {
        *at = value;
    } else {
        return false;
    }
    true
}

impl Loaded {
    fn link(&mut self) {
        self.pos = self.objects.iter().enumerate().map(|(i, o)| (o.id, i)).collect();
        let mut top: Vec<i64> = vec![];
        // Kept apart: a transform is listed both as a component and as a child.
        let mut child_order: HashMap<i64, usize> = HashMap::new();
        let mut comp_order: HashMap<i64, usize> = HashMap::new();
        let mut transform_of: HashMap<i64, i64> = HashMap::new();
        // Parts of an instance that cannot be read stand for the instance itself,
        // so that what was added inside it still shows up below it.
        let mut stands_for: HashMap<i64, i64> = HashMap::new();
        for o in self.objects.iter().filter(|o| o.unreadable) {
            let inst = o.data.local_id("m_PrefabInstance");
            if inst != 0 && self.pos.contains_key(&inst) {
                stands_for.insert(o.id, inst);
                if is_transform(o.class) {
                    transform_of.insert(o.id, inst);
                }
            }
        }
        for o in &self.objects {
            if stands_for.contains_key(&o.id) {
                continue;
            }
            let go = o.data.local_id("m_GameObject");
            let go = stands_for.get(&go).copied().unwrap_or(go);
            if go != 0 {
                self.components.entry(go).or_default().push(o.id);
                if is_transform(o.class) {
                    transform_of.insert(o.id, go);
                }
            }
            let listed = match o.class {
                1 => o.data.get("m_Component").map_or(vec![], |c| {
                    c.items().iter().map(|e| e.local_id("component")).collect()
                }),
                SCENE_ROOTS => o.data.get("m_Roots").map_or(vec![], ids),
                c if is_transform(c) => o.data.get("m_Children").map_or(vec![], ids),
                _ => vec![],
            };
            let order = if o.class == 1 { &mut comp_order } else { &mut child_order };
            for id in listed {
                let n = order.len();
                order.entry(id).or_insert(n);
            }
        }
        for o in &self.objects {
            if !is_transform(o.class) || stands_for.contains_key(&o.id) {
                continue;
            }
            let Some(&go) = transform_of.get(&o.id) else { continue };
            match transform_of.get(&o.data.local_id("m_Father")) {
                Some(&parent) => self.children.entry(parent).or_default().push(go),
                None => top.push(go),
            }
        }
        let transform: HashMap<i64, i64> = transform_of
            .iter()
            .filter(|(t, _)| child_order.contains_key(t))
            .map(|(t, g)| (*g, *t))
            .collect();
        let place = |go: &i64| transform.get(go).and_then(|t| child_order.get(t)).copied().unwrap_or(usize::MAX);
        self.children.values_mut().for_each(|v| v.sort_by_key(place));
        self.components.values_mut().for_each(|v| v.sort_by_key(|c| comp_order.get(c).copied().unwrap_or(usize::MAX)));
        top.sort_by_key(place);
        self.roots = top;
    }

    pub fn object(&self, id: i64) -> Option<&Object> {
        self.pos.get(&id).map(|i| &self.objects[*i])
    }

    pub fn name(&self, go: i64) -> &str {
        self.object(go).and_then(|o| o.data.str("m_Name")).unwrap_or("(unnamed)")
    }

    pub fn comps(&self, go: i64) -> impl Iterator<Item = &Object> {
        self.components.get(&go).into_iter().flatten().filter_map(|c| self.object(*c))
    }

    /// The object, its components and everything below it.
    fn collect(&self, go: i64, into: &mut HashSet<i64>) {
        if !into.insert(go) {
            return;
        }
        into.extend(self.components.get(&go).into_iter().flatten());
        for c in self.children.get(&go).into_iter().flatten() {
            self.collect(*c, into);
        }
    }

    /// GameObject id -> "Root/Child/Leaf".
    pub fn paths(&self) -> HashMap<i64, String> {
        let mut out = HashMap::new();
        let mut todo: Vec<(i64, String)> = self.roots.iter().map(|r| (*r, self.name(*r).to_string())).collect();
        while let Some((id, path)) = todo.pop() {
            if out.contains_key(&id) {
                continue;
            }
            for c in self.children.get(&id).into_iter().flatten() {
                todo.push((*c, format!("{path}/{}", self.name(*c))));
            }
            out.insert(id, path);
        }
        out
    }
}

fn ids(list: &Node) -> Vec<i64> {
    list.items().iter().filter_map(Node::as_ref).map(|r| r.file_id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(s: &str) -> Node {
        yaml::parse_range(s.as_bytes(), 0..s.len()).unwrap()
    }

    #[test]
    fn overrides_reach_nested_values_and_arrays() {
        let mut n = node("a: {x: 1, y: 2}\nlist:\n- {fileID: 5}\nempty:\n");
        assert!(set_property(&mut n, "a.y", Node::scalar("9"), None));
        assert_eq!(n.get("a").unwrap().str("y"), Some("9"));
        assert!(set_property(&mut n, "list.Array.size", Node::scalar("2"), None));
        assert!(set_property(&mut n, "list.Array.data[1]", Node::scalar(""), Some(reference(7))));
        assert_eq!(n.get("list").unwrap().items()[1].as_ref().unwrap().file_id, 7);
        assert!(set_property(&mut n, "list.Array.data[0]", Node::scalar(""), None));
        assert_eq!(n.get("list").unwrap().items()[0].as_ref().unwrap().file_id, 0);
        assert!(!set_property(&mut n, "list.Array.data[8]", Node::scalar("1"), None));
        assert!(!set_property(&mut n, "a.x.deep", Node::scalar("1"), None));
    }

    #[test]
    fn managed_reference_overrides() {
        let mut n = node("references:\n  version: 2\n  RefIds:\n  - rid: 12\n    type: {class: A, ns: B, asm: C}\n    data:\n      Label: old\n");
        assert!(set_property(&mut n, "managedReferences[12].Label", Node::scalar("new"), None));
        let r = &n.get("references").unwrap().get("RefIds").unwrap().items()[0];
        assert_eq!(r.get("data").unwrap().str("Label"), Some("new"));
        assert_eq!(stored(&n, "managedReferences[12].Label").unwrap().text(), Some("new"));
    }

    #[test]
    fn values_are_found_by_override_path() {
        let n = node("a: {x: 1, y: 2}\nlist:\n- name: p\n  tags:\n  - u\n  - v\nempty:\n");
        let text = |p: &str| stored(&n, p).and_then(|n| n.text().map(str::to_string));
        assert_eq!(text("a.y").as_deref(), Some("2"));
        assert_eq!(text("list.Array.size").as_deref(), Some("1"));
        assert_eq!(text("list.Array.data[0].tags.Array.data[1]").as_deref(), Some("v"));
        assert_eq!(text("empty.Array.size").as_deref(), Some("0"));
        for missing in ["a.z", "list.Array.data[1].name", "other"] {
            assert!(stored(&n, missing).is_none());
        }
    }

    #[test]
    fn variant_merges_name_removal_and_addition() {
        let dir = std::env::temp_dir().join(format!("csum-scene-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Assets")).unwrap();
        let w = |n: &str, s: &str| std::fs::write(dir.join("Assets").join(n), s).unwrap();
        let head = "%YAML 1.1\n%TAG !u! tag:unity3d.com,2011:\n";
        w("base.prefab.meta", "fileFormatVersion: 2\nguid: 000000000000000000000000000000aa\n");
        w("base.prefab", &format!("{head}--- !u!1 &10\nGameObject:\n  m_Component:\n  - component: {{fileID: 11}}\n  - component: {{fileID: 12}}\n  m_Name: Base\n  m_IsActive: 1\n--- !u!4 &11\nTransform:\n  m_GameObject: {{fileID: 10}}\n  m_Children: []\n  m_Father: {{fileID: 0}}\n--- !u!65 &12\nBoxCollider:\n  m_GameObject: {{fileID: 10}}\n"));
        w("v.prefab.meta", "fileFormatVersion: 2\nguid: 000000000000000000000000000000bb\n");
        w("v.prefab", &format!("{head}--- !u!1001 &100\nPrefabInstance:\n  m_Modification:\n    m_TransformParent: {{fileID: 0}}\n    m_Modifications:\n    - target: {{fileID: 10, guid: 000000000000000000000000000000aa, type: 3}}\n      propertyPath: m_Name\n      value: Changed\n      objectReference: {{fileID: 0}}\n    m_RemovedComponents:\n    - {{fileID: 12, guid: 000000000000000000000000000000aa, type: 3}}\n  m_SourcePrefab: {{fileID: 100100000, guid: 000000000000000000000000000000aa, type: 3}}\n--- !u!1 &110 stripped\nGameObject:\n  m_CorrespondingSourceObject: {{fileID: 10, guid: 000000000000000000000000000000aa, type: 3}}\n  m_PrefabInstance: {{fileID: 100}}\n--- !u!82 &200\nAudioSource:\n  m_GameObject: {{fileID: 110}}\n"));
        let mut index = Index::new(dir.clone());
        index.refresh();
        let l = Loader::new(&index).load("Assets/v.prefab").unwrap();
        assert_eq!(nested_id(10, 100), 110);
        assert_eq!(l.roots, vec![110]);
        assert_eq!(l.name(110), "v"); // the file name wins over the override
        assert_eq!(l.variant_of.as_deref(), Some("Assets/base.prefab"));
        let kinds: Vec<&str> = l.comps(110).map(|c| c.kind.as_str()).collect();
        assert_eq!(kinds, ["Transform", "AudioSource"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Writes every merged value, named like Unity's SerializedProperty paths,
    /// to compare with what Unity itself loads. One line of JSON per file.
    /// CSUM_PROJECT=<project> CSUM_OUT=<file> cargo test dump_merged -- --ignored
    #[test]
    #[ignore]
    fn dump_merged() {
        use std::io::Write;
        type Fields = serde_json::Map<String, serde_json::Value>;
        fn flat(n: &Node, path: String, ids: &HashMap<i64, String>, out: &mut Fields) {
            if let Some(r) = n.as_ref() {
                let v = match (r.file_id, r.guid) {
                    (0, _) => "@none".into(),
                    (id, Some(g)) => format!("@{g}:{id}"),
                    (id, None) => ids.get(&id).map_or(format!("@lost {id}"), |i| format!("@{i}")),
                };
                out.insert(path, v.into());
                return;
            }
            match n {
                Node::Scalar(s) => {
                    out.insert(path, s.text.clone().into());
                }
                Node::Map(m) => m.iter().for_each(|(k, v)| flat(v, if path.is_empty() { k.clone() } else { format!("{path}.{k}") }, ids, out)),
                Node::Seq(v) => {
                    out.insert(format!("{path}.Array.size"), v.len().to_string().into());
                    v.iter().enumerate().for_each(|(i, v)| flat(v, format!("{path}.Array.data[{i}]"), ids, out));
                }
            }
        }
        let mut index = Index::new(std::env::var("CSUM_PROJECT").unwrap().into());
        index.refresh();
        let mut loader = Loader::new(&index);
        let mut file = std::io::BufWriter::new(std::fs::File::create(std::env::var("CSUM_OUT").unwrap()).unwrap());
        for p in index.files.keys().filter(|p| p.ends_with(".prefab") || p.ends_with(".unity")) {
            let l = match loader.load(p) {
                Ok(l) => l,
                Err(e) => {
                    println!("FAIL {p}: {e}");
                    continue;
                }
            };
            let paths = l.paths();
            let mut walk = vec![];
            let mut todo: Vec<i64> = l.roots.iter().rev().copied().collect();
            while let Some(id) = todo.pop() {
                walk.push(id);
                todo.extend(l.children.get(&id).into_iter().flatten().rev());
            }
            let mut ids = HashMap::new();
            for (i, id) in walk.iter().enumerate() {
                ids.insert(*id, i.to_string());
                l.comps(*id).enumerate().for_each(|(j, c)| {
                    ids.insert(c.id, format!("{i}:{j}"));
                });
            }
            let rows: Vec<_> = walk
                .iter()
                .filter_map(|id| l.object(*id))
                .map(|o| {
                    let comps: Vec<_> = l
                        .comps(o.id)
                        .map(|c| {
                            let mut f = Fields::new();
                            if c.class != 198 {
                                flat(&c.data, String::new(), &ids, &mut f);
                            }
                            serde_json::json!([c.kind, f, c.class])
                        })
                        .collect();
                    serde_json::json!({"path": paths.get(&o.id), "active": o.data.str("m_IsActive") == Some("1"),
                        "unreadable": o.unreadable, "comps": comps})
                })
                .collect();
            writeln!(file, "{}", serde_json::json!({"file": p, "rows": rows, "notes": l.notes})).unwrap();
        }
    }
}
