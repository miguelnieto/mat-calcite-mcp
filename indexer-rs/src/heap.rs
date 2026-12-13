//! Field values of single objects, read from the dump: what the report needs to name things (thread names and
//! states, class loader names, strings) and to list the system properties.
//!
//! An object is found through `o2hprof.index` (its record's position in the dump), read back from the file rather than
//! kept in memory. Its fields are read with the field lists of its class and superclasses, as MAT does.

use crate::analysis::Reachable;
use crate::hprof::{read_id, type_size, T_OBJECT};
use crate::matindex::LongIndexReader;
use crate::parse::{Dump, Model};
use std::collections::HashMap;

const INSTANCE_DUMP: u8 = 0x21;
const OBJ_ARRAY_DUMP: u8 = 0x22;
const PRIM_ARRAY_DUMP: u8 = 0x23;
const T_BOOLEAN: u8 = 4;
const T_CHAR: u8 = 5;
const T_BYTE: u8 = 8;
const T_INT: u8 = 10;

/// A field or element value.
#[derive(Clone, Copy, Debug)]
pub enum Value {
    /// An object reference: its id, or None for null or an object that is not in the snapshot.
    Obj(Option<u32>),
    /// A primitive value: its type and bits.
    Prim(u8, u64),
}

impl Value {
    pub fn obj(self) -> Option<u32> {
        match self {
            Value::Obj(x) => x,
            Value::Prim(..) => None,
        }
    }

    pub fn int(self) -> Option<i64> {
        match self {
            Value::Prim(T_INT, v) => Some(v as u32 as i32 as i64),
            Value::Prim(T_BYTE, v) => Some(v as u8 as i8 as i64),
            Value::Prim(_, v) => Some(v as i64),
            Value::Obj(_) => None,
        }
    }

    pub fn bool(self) -> Option<bool> {
        match self {
            Value::Prim(T_BOOLEAN, v) => Some(v != 0),
            _ => None,
        }
    }
}

pub struct Heap<'a> {
    data: &'a [u8],
    id_size: usize,
    o2hprof: LongIndexReader,
    addrs: &'a [u64],
    r: &'a Reachable,
    /// The instance fields of each class (new id), its own first and then its superclasses': name and type.
    layouts: HashMap<u32, Vec<(String, u8)>>,
    /// Class names by new id.
    names: HashMap<u32, &'a str>,
    /// The names of each class's superclasses, nearest first.
    supers: HashMap<u32, Vec<&'a str>>,
    /// Static fields by class name and field name.
    statics: HashMap<(&'a str, String), Value>,
    /// Each class object's own references: static fields, superclass and loader, by class id.
    class_refs: HashMap<u32, Vec<(String, u32)>>,
    /// Whether UTF-16 strings (`byte[]` with coder 1) are big-endian, as `java.lang.StringUTF16.HI_BYTE_SHIFT` says.
    utf16_big_endian: bool,
}

/// How a string's characters are stored: JDK 8 `char[]`, or a JDK 9+ `byte[]` of Latin-1 or UTF-16 (in the
/// platform's byte order).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Chars {
    Latin1,
    Utf16Be,
    Utf16Le,
}

/// A string's name as MAT gives it (`PrettyPrinter.objectAsString(string, 1024)`), by which its `group_by_value`
/// groups strings: the first 1024 characters (UTF-16 units), each outside printable ASCII written `\uXXXX`, then
/// "..." if there are more. So two strings that differ only after 1024 characters have the same value for MAT.
pub fn mat_name(chars: Chars, bytes: &[u8]) -> String {
    const LIMIT: usize = 1024;
    let units: Box<dyn Iterator<Item = u16>> = match chars {
        Chars::Latin1 => Box::new(bytes.iter().map(|&b| b as u16)),
        Chars::Utf16Be => Box::new(bytes.chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]]))),
        Chars::Utf16Le => Box::new(bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]))),
    };
    let count = match chars {
        Chars::Latin1 => bytes.len(),
        _ => bytes.len() / 2,
    };
    let mut s = String::with_capacity(count.min(LIMIT));
    for u in units.take(LIMIT) {
        if (32..127).contains(&u) {
            s.push(u as u8 as char);
        } else {
            let _ = std::fmt::Write::write_fmt(&mut s, format_args!("\\u{u:04x}"));
        }
    }
    if count > LIMIT {
        s.push_str("...");
    }
    s
}

/// Stored characters as text: at most `max` characters, then "...".
pub fn decode(chars: Chars, bytes: &[u8], max: usize) -> String {
    let units = |big: bool| {
        bytes.chunks_exact(2).map(move |b| if big { u16::from_be_bytes([b[0], b[1]]) } else { u16::from_le_bytes([b[0], b[1]]) })
    };
    let text: Vec<char> = match chars {
        Chars::Latin1 => bytes.iter().take(max + 1).map(|&b| b as char).collect(),
        Chars::Utf16Be | Chars::Utf16Le => char::decode_utf16(units(chars == Chars::Utf16Be))
            .map(|c| c.unwrap_or('\u{fffd}'))
            .take(max + 1)
            .collect(),
    };
    if text.len() > max {
        text[..max].iter().collect::<String>() + "..."
    } else {
        text.into_iter().collect()
    }
}

impl<'a> Heap<'a> {
    pub fn new(data: &'a [u8], dump: &'a Dump, model: &'a Model, r: &'a Reachable, addrs: &'a [u64], o2hprof: LongIndexReader) -> Heap<'a> {
        let id_of = |addr: u64| -> Option<u32> { addrs.binary_search(&addr).ok().map(|k| k as u32) };
        let mut names = HashMap::new();
        let mut layouts = HashMap::new();
        let mut statics = HashMap::new();
        let mut supers = HashMap::new();
        let mut class_refs = HashMap::new();
        for c in &model.classes {
            let id = r.new_id[c.id as usize];
            if id == u32::MAX {
                continue;
            }
            names.insert(id, c.name.as_str());
            let mut layout = Vec::new();
            let mut chain = Vec::new();
            let mut k = Some(c);
            while let Some(class) = k {
                for &(name, ty) in &class.dump.fields {
                    layout.push((dump.string(name), ty));
                }
                if !std::ptr::eq(class, c) {
                    chain.push(class.name.as_str());
                }
                k = model.class_by_addr.get(&class.dump.super_addr).map(|&j| &model.classes[j]);
                if chain.len() > 1000 {
                    break;
                }
            }
            layouts.insert(id, layout);
            supers.insert(id, chain);
            let mut refs = Vec::new();
            for s in &c.dump.statics {
                let v = if s.ty == T_OBJECT { Value::Obj(id_of(s.value)) } else { Value::Prim(s.ty, s.value) };
                if let Value::Obj(Some(x)) = v {
                    refs.push((dump.string(s.name), x));
                }
                statics.insert((c.name.as_str(), dump.string(s.name)), v);
            }
            if let Some(x) = id_of(c.dump.super_addr) {
                refs.push(("<super>".to_string(), x));
            }
            if let Some(x) = id_of(c.loader).or_else(|| (c.loader == 0).then_some(0).filter(|_| addrs.first() == Some(&0))) {
                refs.push(("<classloader>".to_string(), x));
            }
            class_refs.insert(id, refs);
        }
        let utf16_big_endian =
            statics.get(&("java.lang.StringUTF16", "HI_BYTE_SHIFT".to_string())).and_then(|v| v.int()).is_some_and(|s| s == 8);
        Heap { data, id_size: model.id_size, o2hprof, addrs, r, layouts, names, supers, statics, class_refs, utf16_big_endian }
    }

    pub fn static_field(&self, class: &str, field: &str) -> Option<Value> {
        self.statics.get(&(class, field.to_string())).copied()
    }

    fn id_of(&self, addr: u64) -> Option<u32> {
        if addr == 0 {
            return None;
        }
        self.addrs.binary_search(&addr).ok().map(|k| k as u32)
    }

    fn record(&self, id: u32) -> Option<&'a [u8]> {
        let at = self.o2hprof.get(id as u64)? as usize;
        self.data.get(at..)
    }

    /// The class (new id) of an object.
    pub fn class_id_of(&self, id: u32) -> u32 {
        self.r.class_of[id as usize]
    }

    /// The class name of an object.
    pub fn class_name(&self, id: u32) -> &str {
        self.names.get(&self.r.class_of[id as usize]).copied().unwrap_or("?")
    }

    /// Whether the object's class is `name` or a subclass of it.
    pub fn is_instance_of(&self, id: u32, name: &str) -> bool {
        self.superclasses(self.r.class_of[id as usize]).any(|n| n == name)
    }

    /// The classes (new ids) that are `name` or a subclass of it.
    pub fn classes_instance_of(&self, name: &str) -> std::collections::HashSet<u32> {
        self.names.keys().copied().filter(|&k| self.superclasses(k).any(|n| n == name)).collect()
    }

    /// The class's name, then its superclasses' names.
    fn superclasses(&self, class: u32) -> impl Iterator<Item = &str> + '_ {
        self.names.get(&class).copied().into_iter().chain(self.supers.get(&class).into_iter().flatten().copied())
    }

    /// Whether an object is a class object.
    pub fn is_class(&self, id: u32) -> bool {
        self.names.contains_key(&id)
    }

    /// The names of the references from one object to another, as MAT names them: fields, array indexes (`[3]`),
    /// static fields, `<class>`, `<super>`, `<classloader>`.
    pub fn references(&self, from: u32, to: u32) -> Vec<String> {
        let mut out = Vec::new();
        if self.r.class_of[from as usize] == to {
            out.push("<class>".to_string());
        }
        if let Some(refs) = self.class_refs.get(&from) {
            out.extend(refs.iter().filter(|(_, x)| *x == to).map(|(n, _)| n.clone()));
            return out;
        }
        if let Some(elements) = self.elements(from) {
            out.extend(elements.iter().enumerate().filter(|(_, e)| **e == Some(to)).take(3).map(|(k, _)| format!("[{k}]")));
            return out;
        }
        let Some(rec) = self.record(from) else { return out };
        if rec[0] != INSTANCE_DUMP {
            return out;
        }
        let ids = self.id_size;
        let data_at = 1 + ids + 4 + ids + 4;
        let Some(data) = rec
            .get(1 + ids + 4 + ids..data_at)
            .and_then(|b| b.try_into().ok())
            .map(|b: [u8; 4]| u32::from_be_bytes(b) as usize)
            .and_then(|len| rec.get(data_at..data_at + len))
        else {
            return out;
        };
        let Some(layout) = self.layouts.get(&self.r.class_of[from as usize]) else { return out };
        let mut at = 0;
        for (field, ty) in layout {
            let Ok(size) = type_size(*ty, ids) else { break };
            if *ty == T_OBJECT && data.get(at..at + size).is_some_and(|b| self.id_of(read_id(b)) == Some(to)) {
                out.push(field.clone());
            }
            at += size;
        }
        out
    }

    /// The value of an instance field, found by name; the subclass's field when several classes declare one.
    /// An instance's field values as they lie in the dump, references as addresses; None for an object that is not an
    /// instance (an array, a class) or not in the dump.
    pub fn instance_data(&self, id: u32) -> Option<&'a [u8]> {
        let rec = self.record(id)?;
        if rec[0] != INSTANCE_DUMP {
            return None;
        }
        let ids = self.id_size;
        // id, stack serial, class id, length
        let data_at = 1 + ids + 4 + ids + 4;
        let len = u32::from_be_bytes(rec.get(1 + ids + 4 + ids..data_at)?.try_into().ok()?) as usize;
        rec.get(data_at..data_at + len)
    }

    /// Whether the instances of a class (new id) have fields, their own or their superclasses'.
    pub fn has_fields(&self, class: u32) -> bool {
        self.layouts.get(&class).is_some_and(|l| !l.is_empty())
    }

    /// An instance's fields, its class's first and then its superclasses', with their values.
    pub fn fields(&self, id: u32) -> Vec<(&str, Value)> {
        let (Some(data), Some(layout)) = (self.instance_data(id), self.layouts.get(&self.r.class_of[id as usize])) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut at = 0;
        for (field, ty) in layout {
            let Ok(size) = type_size(*ty, self.id_size) else { break };
            let Some(bytes) = data.get(at..at + size) else { break };
            out.push((
                field.as_str(),
                if *ty == T_OBJECT {
                    Value::Obj(self.id_of(read_id(bytes)))
                } else {
                    Value::Prim(*ty, bytes.iter().fold(0u64, |v, &b| (v << 8) | b as u64))
                },
            ));
            at += size;
        }
        out
    }

    pub fn field(&self, id: u32, name: &str) -> Option<Value> {
        let data = self.instance_data(id)?;
        let ids = self.id_size;
        let layout = self.layouts.get(&self.r.class_of[id as usize])?;
        let mut at = 0;
        for (field, ty) in layout {
            let size = type_size(*ty, ids).ok()?;
            if field == name {
                let bytes = data.get(at..at + size)?;
                return Some(if *ty == T_OBJECT {
                    Value::Obj(self.id_of(read_id(bytes)))
                } else {
                    Value::Prim(*ty, bytes.iter().fold(0u64, |v, &b| (v << 8) | b as u64))
                });
            }
            at += size;
        }
        None
    }

    pub fn field_obj(&self, id: u32, name: &str) -> Option<u32> {
        self.field(id, name)?.obj()
    }

    /// The elements of an object array.
    pub fn elements(&self, id: u32) -> Option<Vec<Option<u32>>> {
        let rec = self.record(id)?;
        if rec[0] != OBJ_ARRAY_DUMP {
            return None;
        }
        let ids = self.id_size;
        let len = u32::from_be_bytes(rec.get(1 + ids + 4..1 + ids + 8)?.try_into().ok()?) as usize;
        let at = 1 + ids + 8 + ids;
        let body = rec.get(at..at + len * ids)?;
        Some(body.chunks_exact(ids).map(|b| self.id_of(read_id(b))).collect())
    }

    /// A primitive array: its element type and raw (big-endian) bytes.
    pub fn primitives(&self, id: u32) -> Option<(u8, &'a [u8])> {
        let rec = self.record(id)?;
        if rec[0] != PRIM_ARRAY_DUMP {
            return None;
        }
        let ids = self.id_size;
        let len = u32::from_be_bytes(rec.get(1 + ids + 4..1 + ids + 8)?.try_into().ok()?) as usize;
        let ty = *rec.get(1 + ids + 8)?;
        let size = type_size(ty, ids).ok()?;
        Some((ty, rec.get(1 + ids + 9..1 + ids + 9 + len * size)?))
    }

    /// The stored characters of a `java.lang.String`, or of a `char[]`, as they are in the dump.
    pub fn string_chars(&self, id: u32) -> Option<(Chars, &'a [u8])> {
        // before JDK 7u6 a string is the slice offset..offset + count of its char[], which strings may share
        let (value, coder, slice) = if self.class_name(id) == "java.lang.String" {
            let value = self.field_obj(id, "value")?;
            let coder = self.field(id, "coder").and_then(|v| v.int());
            let offset = self.field(id, "offset").and_then(|v| v.int());
            let count = self.field(id, "count").and_then(|v| v.int());
            (value, coder, offset.zip(count))
        } else {
            (id, None, None)
        };
        let (ty, mut bytes) = self.primitives(value)?;
        if let (Some((offset, count)), T_CHAR) = (slice, ty) {
            let (from, to) = (offset.max(0) as usize * 2, (offset.max(0) + count.max(0)) as usize * 2);
            bytes = bytes.get(from..to.min(bytes.len()))?;
        }
        let chars = match (ty, coder) {
            (T_CHAR, _) => Chars::Utf16Be,
            (T_BYTE, Some(1)) if self.utf16_big_endian => Chars::Utf16Be,
            (T_BYTE, Some(1)) => Chars::Utf16Le,
            (T_BYTE, _) => Chars::Latin1,
            _ => return None,
        };
        Some((chars, bytes))
    }

    /// The text of a `java.lang.String`, or of a `char[]`; at most `max` characters, then "...".
    pub fn string(&self, id: u32, max: usize) -> Option<String> {
        let (chars, bytes) = self.string_chars(id)?;
        Some(decode(chars, bytes, max))
    }

    /// The entries of a `java.util.Hashtable`, `HashMap`, `ConcurrentHashMap` or `Properties` (whose entries are in
    /// a `map` field from JDK 9): at most `max`.
    pub fn map_entries(&self, map: u32, max: usize) -> Vec<(Option<u32>, Option<u32>)> {
        let mut out = Vec::new();
        let map = match self.field_obj(map, "map") {
            Some(inner) if self.field_obj(map, "table").is_none() => inner,
            _ => map,
        };
        let Some(table) = self.field_obj(map, "table") else { return out };
        let Some(buckets) = self.elements(table) else { return out };
        for mut e in buckets.into_iter().flatten() {
            let mut guard = 0;
            loop {
                let key = self.field_obj(e, "key");
                let value = self.field(e, "value").or_else(|| self.field(e, "val")).and_then(|v| v.obj());
                out.push((key, value));
                if out.len() >= max {
                    return out;
                }
                match self.field_obj(e, "next") {
                    Some(n) if guard < 1_000_000 => e = n,
                    _ => break,
                }
                guard += 1;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mat_names_strings_as_its_group_by_value_does() {
        assert_eq!(mat_name(Chars::Latin1, b"abc"), "abc");
        // outside printable ASCII: \uXXXX, per UTF-16 unit
        assert_eq!(mat_name(Chars::Latin1, &[b'a', 0xe9, b'\n']), "a\\u00e9\\u000a");
        assert_eq!(mat_name(Chars::Utf16Be, &[0, b'x', 0x20, 0xac]), "x\\u20ac");
        assert_eq!(mat_name(Chars::Utf16Le, &[b'x', 0, 0xac, 0x20]), "x\\u20ac");
        // cut after 1024 characters: strings that differ after them have the same name
        let a: Vec<u8> = std::iter::repeat_n(b'a', 1024).chain(*b"one").collect();
        let b: Vec<u8> = std::iter::repeat_n(b'a', 1024).chain(*b"two").collect();
        assert_eq!(mat_name(Chars::Latin1, &a), mat_name(Chars::Latin1, &b));
        assert!(mat_name(Chars::Latin1, &a).ends_with("a..."));
        assert_ne!(mat_name(Chars::Latin1, &a[..1024]), mat_name(Chars::Latin1, &a));
    }
}
