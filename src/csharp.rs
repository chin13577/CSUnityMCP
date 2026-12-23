//! Finds the declared type of a serialized field in the project's C# source.
//! The saved files do not say whether `1` is a whole number, a fraction or text,
//! or what an empty reference may point at. Whatever is unclear yields None.

use crate::index::{Guid, Index};
use std::collections::HashSet;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Class {
    pub name: String,
    pub bases: Vec<String>,
    pub is_enum: bool,
    /// (type, name)
    pub fields: Vec<(String, String)>,
}

/// Replaces comments, text and character literals by blanks.
fn bare(src: &str) -> String {
    let c: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < c.len() {
        let two = (c[i], c.get(i + 1).copied().unwrap_or(' '));
        if two == ('/', '/') || (c[i] == '#' && out.trim_end_matches([' ', '\t']).ends_with('\n')) {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if two == ('/', '*') {
            i += 2;
            while i < c.len() && !(c[i] == '*' && c.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
            out.push(' ');
        } else if c[i] == '"' || c[i] == '\'' {
            let q = c[i];
            let verbatim = q == '"' && (out.ends_with('@') || out.ends_with("@$"));
            i += 1;
            while i < c.len() && (c[i] != q || (verbatim && c.get(i + 1) == Some(&q))) {
                i += if verbatim { 1 + (c[i] == q) as usize } else { 1 + (c[i] == '\\') as usize };
            }
            i += 1;
            out.push('0');
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    out
}

pub fn classes(src: &str) -> Vec<Class> {
    let src = bare(src);
    let head = regex::Regex::new(r"\b(class|struct|enum)\s+(\w+)\s*(<[^{>]*>)?\s*(?::([^{]*))?\{").unwrap();
    let field = regex::Regex::new(r"^(?:\s*\[[^\]]*\])*\s*((?:\w+\s+)*?)([\w.]+(?:\s*<[\w\s.,<>\[\]]+>)?(?:\s*\[\s*\])?\??)\s+(\w+(?:\s*,\s*\w+)*)\s*(?:=.*)?$").unwrap();
    let mut out = vec![];
    for h in head.captures_iter(&src) {
        let start = h.get(0).unwrap().end();
        let bases = h.get(4).map_or(vec![], |b| {
            b.as_str().split(" where ").next().unwrap_or("").split(',').map(|b| b.trim().to_string()).filter(|b| !b.is_empty()).collect()
        });
        let mut class = Class { name: h[2].to_string(), bases, is_enum: &h[1] == "enum", fields: vec![] };
        let (mut depth, mut round) = (1, 0);
        let mut line = String::new();
        for ch in src[start..].chars() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    if depth == 1 && !line.contains('=') {
                        line.clear();
                    }
                }
                '(' => round += 1,
                ')' => round -= 1,
                ';' if depth == 1 && round == 0 => {
                    let flat = line.split_whitespace().collect::<Vec<_>>().join(" ");
                    if let Some(f) = field.captures(&flat).filter(|_| !flat.contains("=>")) {
                        let words: Vec<&str> = f[1].split_whitespace().collect();
                        let fixed = words.iter().any(|w| ["static", "const", "readonly", "event", "delegate"].contains(w));
                        if !fixed && !class.is_enum && !["return", "using", "event", "delegate"].contains(&&f[2]) {
                            let kind = f[2].replace(' ', "");
                            class.fields.extend(f[3].split(',').map(|n| (kind.clone(), n.trim().to_string())));
                        }
                    }
                    line.clear();
                }
                _ => {}
            }
            if depth == 1 && ch != ';' && ch != '}' {
                line.push(ch);
            }
        }
        out.push(class);
    }
    out
}

/// Every class of that name in the project. More than one means: do not guess.
fn find(index: &Index, name: &str, near: &[Class]) -> Option<Class> {
    let short = name.rsplit('.').next()?;
    if let Some(c) = near.iter().find(|c| c.name == short) {
        return Some(c.clone());
    }
    let file = format!("/{short}.cs");
    let mut hits = index.files.keys().filter(|p| p.ends_with(&file));
    let path = hits.next()?;
    if hits.next().is_some() {
        return None;
    }
    read(index, path).into_iter().find(|c| c.name == short)
}

fn read(index: &Index, path: &str) -> Vec<Class> {
    std::fs::read(index.root.join(path)).map_or(vec![], |b| classes(&String::from_utf8_lossy(&b)))
}

fn script(index: &Index, script: Guid) -> Option<(Class, Vec<Class>)> {
    let path = index.path_of(script).filter(|p| p.ends_with(".cs"))?;
    let all = read(index, path);
    let stem = path.rsplit('/').next()?.strip_suffix(".cs")?;
    let main = all.iter().find(|c| c.name == stem)?.clone();
    Some((main, all))
}

/// Names of the script's class and of everything it is derived from.
pub fn lineage(index: &Index, guid: Guid) -> Vec<String> {
    let Some((mut class, near)) = script(index, guid) else { return vec![] };
    let mut out = vec![class.name.clone()];
    let mut seen = HashSet::new();
    loop {
        out.extend(class.bases.iter().map(|b| b.rsplit('.').next().unwrap_or(b).to_string()));
        let next = class.bases.iter().find_map(|b| find(index, b, &near));
        match next {
            Some(c) if seen.insert(c.name.clone()) => class = c,
            _ => return out,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Whole { min: i128, max: i128 },
    /// `single` is float, otherwise double.
    Fraction { single: bool },
    Bool,
    Text,
    Enum(String),
    /// Any other type, by name.
    Other(String),
}

fn kind(t: &str) -> Kind {
    let whole = |min: i128, max: i128| Kind::Whole { min, max };
    match t {
        "int" | "Int32" => whole(i32::MIN.into(), i32::MAX.into()),
        "uint" | "UInt32" => whole(0, u32::MAX.into()),
        "long" | "Int64" => whole(i64::MIN.into(), i64::MAX.into()),
        "ulong" | "UInt64" => whole(0, u64::MAX.into()),
        "short" | "Int16" => whole(i16::MIN.into(), i16::MAX.into()),
        "ushort" | "UInt16" | "char" => whole(0, u16::MAX.into()),
        "byte" => whole(0, 255),
        "sbyte" => whole(-128, 127),
        "float" | "Single" => Kind::Fraction { single: true },
        "double" | "Double" => Kind::Fraction { single: false },
        "bool" | "Boolean" => Kind::Bool,
        "string" | "String" => Kind::Text,
        _ => Kind::Other(t.to_string()),
    }
}

/// Type of `path` (as Unity writes it) in a component running that script.
pub fn declared(index: &Index, guid: Guid, path: &str) -> Option<Kind> {
    let (mut class, near) = script(index, guid)?;
    let mut parts = path.split('.').peekable();
    loop {
        let name = parts.next()?;
        let mut from = class.clone();
        let mut seen = HashSet::new();
        let mut t = loop {
            if let Some(f) = from.fields.iter().find(|f| f.1 == name) {
                break f.0.trim_end_matches('?').to_string();
            }
            from = from.bases.iter().find_map(|b| find(index, b, &near))?;
            if !seen.insert(from.name.clone()) {
                return None;
            }
        };
        if parts.peek() == Some(&"Array") {
            parts.next();
            if !parts.next()?.starts_with("data[") {
                return None;
            }
            t = match t.strip_suffix("[]") {
                Some(e) => e.to_string(),
                None => t.strip_suffix('>')?.rsplit_once("List<")?.1.to_string(),
            };
        }
        let short = t.rsplit('.').next()?.to_string();
        let Some(rest) = parts.peek().copied() else {
            return Some(match kind(&short) {
                Kind::Other(t) => match find(index, &t, &near) {
                    // An enum with its own storage type takes another size in lists.
                    Some(c) if c.is_enum && (c.bases.is_empty() || c.bases[0] == "int") => Kind::Enum(t),
                    _ => Kind::Other(t),
                },
                k => k,
            });
        };
        match short.as_str() {
            "Vector2" | "Vector3" | "Vector4" | "Quaternion" | "Color" | "Rect" if rest.len() <= 6 => return Some(Kind::Fraction { single: true }),
            "Vector2Int" | "Vector3Int" | "LayerMask" => return Some(kind("int")),
            _ => class = find(index, &short, &near)?,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_fields() {
        let c = classes(
            r#"namespace N { // class Fake { int no; }
            [Serializable] public class Item { public string name = "a;b{"; public int amount, extra; public List<Foo> l = new List<Foo>() { }; }
            public enum Kind { A, B }
            public class Holder : Base<int>, IThing {
              [SerializeField, Range(0, 1)] private float f = 1.5f; [Header("x")] [SerializeField] protected Sprite[] icons;
              public static int no; const int No2 = 1; public int Prop { get; set; } public int Calc => 3;
              void M(int a) { int local = 1; return; }
              public Dictionary<string, int> d;
              public UnityEngine.UI.Image img; public Kind kind = Kind.B; int[] arr = { 1, 2 }; public Kind after;
            } }"#,
        );
        let f = |n: &str| c.iter().find(|c| c.name == n).unwrap().fields.iter().map(|(t, n)| format!("{t} {n}")).collect::<Vec<_>>();
        assert_eq!(f("Item"), ["string name", "int amount", "int extra", "List<Foo> l"]);
        assert_eq!(f("Holder"), ["float f", "Sprite[] icons", "Dictionary<string,int> d", "UnityEngine.UI.Image img", "Kind kind", "int[] arr", "Kind after"]);
        assert!(c.iter().any(|c| c.name == "Kind" && c.is_enum));
        assert_eq!(c.iter().find(|c| c.name == "Holder").unwrap().bases[1], "IThing");
    }
}
