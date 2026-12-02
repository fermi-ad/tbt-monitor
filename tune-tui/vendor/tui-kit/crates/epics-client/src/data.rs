//! Any PV Access value as a tree ([`PvData`]) and any PV's type
//! ([`PvType`]), with the conversion to and from the pre-order rows
//! ([`FieldRow`]) that carry values across the C++ bridge, and the leaf
//! list ([`FieldSet`]s) a put or an RPC sends.
//!
//! Every scalar keeps its wire type and its exact value: an int64 or a
//! uint64 never passes through a double.
use crate::types::{Column, PvValue};
pub use pvxs_sys::{FieldRow, FieldSet};

/// `FieldRow::kind` / `FieldSet::kind` codes (the bridge's contract).
pub mod kind {
    pub const NULL: u8 = 0;
    pub const BOOL: u8 = 1;
    pub const INT: u8 = 2;
    pub const UINT: u8 = 3;
    pub const FLOAT: u8 = 4;
    pub const STRING: u8 = 5;
    pub const STRUCT: u8 = 6;
    pub const UNION: u8 = 7;
    pub const ANY: u8 = 8;
    pub const BOOL_ARRAY: u8 = 9;
    pub const INT_ARRAY: u8 = 10;
    pub const UINT_ARRAY: u8 = 11;
    pub const FLOAT_ARRAY: u8 = 12;
    pub const STRING_ARRAY: u8 = 13;
    pub const STRUCT_ARRAY: u8 = 14;
    pub const UNION_ARRAY: u8 = 15;
    pub const ANY_ARRAY: u8 = 16;
}

/// A scalar's wire type, width included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScalarType {
    Bool,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Str,
}

impl ScalarType {
    /// PVXS's TypeCode name (`int16_t`, `double`, `string`).
    pub fn name(self) -> &'static str {
        match self {
            ScalarType::Bool => "bool",
            ScalarType::I8 => "int8_t",
            ScalarType::I16 => "int16_t",
            ScalarType::I32 => "int32_t",
            ScalarType::I64 => "int64_t",
            ScalarType::U8 => "uint8_t",
            ScalarType::U16 => "uint16_t",
            ScalarType::U32 => "uint32_t",
            ScalarType::U64 => "uint64_t",
            ScalarType::F32 => "float",
            ScalarType::F64 => "double",
            ScalarType::Str => "string",
        }
    }

    /// From a TypeCode name, with or without `[]`.
    pub fn from_name(name: &str) -> Option<ScalarType> {
        let n = name.strip_suffix("[]").unwrap_or(name);
        Some(match n {
            "bool" => ScalarType::Bool,
            "int8_t" => ScalarType::I8,
            "int16_t" => ScalarType::I16,
            "int32_t" => ScalarType::I32,
            "int64_t" => ScalarType::I64,
            "uint8_t" => ScalarType::U8,
            "uint16_t" => ScalarType::U16,
            "uint32_t" => ScalarType::U32,
            "uint64_t" => ScalarType::U64,
            "float" => ScalarType::F32,
            "double" => ScalarType::F64,
            "string" => ScalarType::Str,
            _ => return None,
        })
    }

    pub fn is_signed(self) -> bool {
        matches!(
            self,
            ScalarType::I8 | ScalarType::I16 | ScalarType::I32 | ScalarType::I64
        )
    }

    pub fn is_unsigned(self) -> bool {
        matches!(
            self,
            ScalarType::U8 | ScalarType::U16 | ScalarType::U32 | ScalarType::U64
        )
    }

    pub fn is_float(self) -> bool {
        matches!(self, ScalarType::F32 | ScalarType::F64)
    }

    /// The type a row of `kind` has when its name says nothing.
    fn default_for(kind: u8) -> Option<ScalarType> {
        Some(match kind {
            kind::BOOL | kind::BOOL_ARRAY => ScalarType::Bool,
            kind::INT | kind::INT_ARRAY => ScalarType::I64,
            kind::UINT | kind::UINT_ARRAY => ScalarType::U64,
            kind::FLOAT | kind::FLOAT_ARRAY => ScalarType::F64,
            kind::STRING | kind::STRING_ARRAY => ScalarType::Str,
            _ => return None,
        })
    }
}

/// A scalar's value: integers exact, signed or unsigned.
#[derive(Debug, Clone, PartialEq)]
pub enum Scalar {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Text(String),
}

/// An array's values, one vector per family.
#[derive(Debug, Clone, PartialEq)]
pub enum ScalarArray {
    Bool(Vec<bool>),
    Int(Vec<i64>),
    UInt(Vec<u64>),
    Float(Vec<f64>),
    Text(Vec<String>),
}

impl ScalarArray {
    pub fn len(&self) -> usize {
        match self {
            ScalarArray::Bool(v) => v.len(),
            ScalarArray::Int(v) => v.len(),
            ScalarArray::UInt(v) => v.len(),
            ScalarArray::Float(v) => v.len(),
            ScalarArray::Text(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Element `i` as a scalar.
    pub fn get(&self, i: usize) -> Option<Scalar> {
        match self {
            ScalarArray::Bool(v) => v.get(i).map(|x| Scalar::Bool(*x)),
            ScalarArray::Int(v) => v.get(i).map(|x| Scalar::Int(*x)),
            ScalarArray::UInt(v) => v.get(i).map(|x| Scalar::UInt(*x)),
            ScalarArray::Float(v) => v.get(i).map(|x| Scalar::Float(*x)),
            ScalarArray::Text(v) => v.get(i).map(|x| Scalar::Text(x.clone())),
        }
    }
}

/// Any value PV Access carries.
#[derive(Debug, Clone, PartialEq)]
pub enum PvData {
    Null,
    Scalar(ScalarType, Scalar),
    Array(ScalarType, ScalarArray),
    Struct {
        id: String,
        fields: Vec<(String, PvData)>,
    },
    /// A union and its selected member, if any.
    Union {
        id: String,
        selected: Option<(String, Box<PvData>)>,
    },
    /// A variant union (`any`) and what it holds, if anything.
    Any(Option<Box<PvData>>),
    StructArray {
        id: String,
        items: Vec<PvData>,
    },
    UnionArray(Vec<PvData>),
    AnyArray(Vec<PvData>),
}

/// What a [`PvType`] node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeKind {
    Null,
    Scalar(ScalarType),
    Array(ScalarType),
    Struct,
    Union,
    Any,
    StructArray,
    UnionArray,
    AnyArray,
}

/// A PV's type: a member's name, what it is, its type ID
/// (`epics:nt/NTScalar:1.0`) and its members (a structure's fields, a
/// union's choices, a structure array's element fields).
#[derive(Debug, Clone, PartialEq)]
pub struct PvType {
    pub name: String,
    pub kind: TypeKind,
    pub id: String,
    pub members: Vec<PvType>,
}

impl PvType {
    /// The member at a dotted path (`""` is this node).
    pub fn at(&self, path: &str) -> Option<&PvType> {
        if path.is_empty() {
            return Some(self);
        }
        let (head, rest) = path.split_once('.').unwrap_or((path, ""));
        self.members
            .iter()
            .find(|m| m.name == head)
            .and_then(|m| m.at(rest))
    }

    /// One line per node, indented two spaces a level:
    /// `name  type  id`.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        for m in &self.members {
            m.push_lines(0, &mut out);
        }
        out
    }

    fn push_lines(&self, depth: usize, out: &mut Vec<String>) {
        let ty = match self.kind {
            TypeKind::Null => "null".to_string(),
            TypeKind::Scalar(t) => t.name().to_string(),
            TypeKind::Array(t) => format!("{}[]", t.name()),
            TypeKind::Struct => "struct".into(),
            TypeKind::Union => "union".into(),
            TypeKind::Any => "any".into(),
            TypeKind::StructArray => "struct[]".into(),
            TypeKind::UnionArray => "union[]".into(),
            TypeKind::AnyArray => "any[]".into(),
        };
        let id = if self.id.is_empty() {
            String::new()
        } else {
            format!("  {}", self.id)
        };
        out.push(format!("{}{}  {}{}", "  ".repeat(depth), self.name, ty, id));
        for m in &self.members {
            m.push_lines(depth + 1, out);
        }
    }
}

/// Rows that are not a tree.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DataError {
    #[error("row {0} is deeper than its parent allows")]
    BadDepth(usize),
    #[error("unknown field kind {0}")]
    BadKind(u8),
    #[error("no rows")]
    Empty,
}

// ── rows → tree ───────────────────────────────────────────────────────────

/// Rebuild a value from its pre-order rows.
pub fn from_rows(rows: &[FieldRow]) -> Result<PvData, DataError> {
    if rows.is_empty() {
        return Err(DataError::Empty);
    }
    let mut i = 0;
    let v = data_at(rows, &mut i)?;
    Ok(v)
}

/// The children of the row at `parent`: the indices of the rows one level
/// deeper, up to the first row at or above its depth.
fn children(rows: &[FieldRow], parent: usize) -> Result<Vec<usize>, DataError> {
    let d = rows[parent].depth;
    let mut out = Vec::new();
    let mut j = parent + 1;
    while j < rows.len() && rows[j].depth > d {
        if rows[j].depth == d + 1 {
            out.push(j);
        } else if out.is_empty() || rows[j].depth > rows[j - 1].depth + 1 {
            return Err(DataError::BadDepth(j));
        }
        j += 1;
    }
    Ok(out)
}

/// The value of the row at `*i`; leaves `*i` past its subtree.
fn data_at(rows: &[FieldRow], i: &mut usize) -> Result<PvData, DataError> {
    let at = *i;
    let r = &rows[at];
    let kids = children(rows, at)?;
    let end = subtree_end(rows, at);
    let sub = |k: usize| -> Result<PvData, DataError> {
        let mut j = k;
        data_at(rows, &mut j)
    };
    let ty = || ScalarType::from_name(&r.type_name).or(ScalarType::default_for(r.kind));
    let v = match r.kind {
        kind::NULL => PvData::Null,
        kind::BOOL => PvData::Scalar(ScalarType::Bool, Scalar::Bool(r.b)),
        kind::INT => PvData::Scalar(ty().unwrap_or(ScalarType::I64), Scalar::Int(r.i)),
        kind::UINT => PvData::Scalar(ty().unwrap_or(ScalarType::U64), Scalar::UInt(r.u)),
        kind::FLOAT => PvData::Scalar(ty().unwrap_or(ScalarType::F64), Scalar::Float(r.f)),
        kind::STRING => PvData::Scalar(ScalarType::Str, Scalar::Text(r.s.clone())),
        kind::BOOL_ARRAY => PvData::Array(ScalarType::Bool, ScalarArray::Bool(r.ab.clone())),
        kind::INT_ARRAY => PvData::Array(
            ty().unwrap_or(ScalarType::I64),
            ScalarArray::Int(r.ai.clone()),
        ),
        kind::UINT_ARRAY => PvData::Array(
            ty().unwrap_or(ScalarType::U64),
            ScalarArray::UInt(r.au.clone()),
        ),
        kind::FLOAT_ARRAY => PvData::Array(
            ty().unwrap_or(ScalarType::F64),
            ScalarArray::Float(r.af.clone()),
        ),
        kind::STRING_ARRAY => PvData::Array(ScalarType::Str, ScalarArray::Text(r.as_.clone())),
        kind::STRUCT => PvData::Struct {
            id: r.id.clone(),
            fields: kids
                .iter()
                .map(|&k| Ok((rows[k].name.clone(), sub(k)?)))
                .collect::<Result<_, DataError>>()?,
        },
        kind::UNION => PvData::Union {
            id: r.id.clone(),
            selected: match kids.first() {
                Some(&k) => Some((rows[k].name.clone(), Box::new(sub(k)?))),
                None => None,
            },
        },
        kind::ANY => PvData::Any(match kids.first() {
            Some(&k) => Some(Box::new(sub(k)?)),
            None => None,
        }),
        kind::STRUCT_ARRAY => PvData::StructArray {
            id: r.id.clone(),
            items: kids.iter().map(|&k| sub(k)).collect::<Result<_, _>>()?,
        },
        kind::UNION_ARRAY => {
            PvData::UnionArray(kids.iter().map(|&k| sub(k)).collect::<Result<_, _>>()?)
        }
        kind::ANY_ARRAY => {
            PvData::AnyArray(kids.iter().map(|&k| sub(k)).collect::<Result<_, _>>()?)
        }
        k => return Err(DataError::BadKind(k)),
    };
    *i = end;
    Ok(v)
}

/// The index just past the subtree rooted at `at`.
fn subtree_end(rows: &[FieldRow], at: usize) -> usize {
    let d = rows[at].depth;
    let mut j = at + 1;
    while j < rows.len() && rows[j].depth > d {
        j += 1;
    }
    j
}

/// Rebuild a type from its pre-order rows (data in them is ignored). A
/// structure array's members are its first element's fields (an `info`
/// walk sends one prototype element).
pub fn type_from_rows(rows: &[FieldRow]) -> Result<PvType, DataError> {
    if rows.is_empty() {
        return Err(DataError::Empty);
    }
    type_at(rows, 0)
}

fn type_at(rows: &[FieldRow], at: usize) -> Result<PvType, DataError> {
    let r = &rows[at];
    let kids = children(rows, at)?;
    let ty = ScalarType::from_name(&r.type_name).or(ScalarType::default_for(r.kind));
    let kind = match r.kind {
        kind::NULL => TypeKind::Null,
        kind::BOOL | kind::INT | kind::UINT | kind::FLOAT | kind::STRING => {
            TypeKind::Scalar(ty.ok_or(DataError::BadKind(r.kind))?)
        }
        kind::BOOL_ARRAY
        | kind::INT_ARRAY
        | kind::UINT_ARRAY
        | kind::FLOAT_ARRAY
        | kind::STRING_ARRAY => TypeKind::Array(ty.ok_or(DataError::BadKind(r.kind))?),
        kind::STRUCT => TypeKind::Struct,
        kind::UNION => TypeKind::Union,
        kind::ANY => TypeKind::Any,
        kind::STRUCT_ARRAY => TypeKind::StructArray,
        kind::UNION_ARRAY => TypeKind::UnionArray,
        kind::ANY_ARRAY => TypeKind::AnyArray,
        k => return Err(DataError::BadKind(k)),
    };
    let members = match kind {
        TypeKind::Struct | TypeKind::Union => kids
            .iter()
            .map(|&k| type_at(rows, k))
            .collect::<Result<_, _>>()?,
        TypeKind::StructArray => match kids.first() {
            Some(&k) => type_at(rows, k)?.members,
            None => Vec::new(),
        },
        _ => Vec::new(),
    };
    Ok(PvType {
        name: r.name.clone(),
        kind,
        id: r.id.clone(),
        members,
    })
}

// ── tree → rows ───────────────────────────────────────────────────────────

/// A value's pre-order rows (the inverse of [`from_rows`]).
pub fn rows_of(data: &PvData) -> Vec<FieldRow> {
    let mut out = Vec::new();
    push_rows(data, "", 0, &mut out);
    out
}

fn push_rows(data: &PvData, name: &str, depth: u32, out: &mut Vec<FieldRow>) {
    let mut row = FieldRow {
        depth,
        name: name.to_string(),
        ..Default::default()
    };
    match data {
        PvData::Null => row.kind = kind::NULL,
        PvData::Scalar(t, v) => {
            row.type_name = t.name().to_string();
            fill_scalar(
                &mut row.kind,
                &mut row.b,
                &mut row.i,
                &mut row.u,
                &mut row.f,
                &mut row.s,
                v,
            );
        }
        PvData::Array(t, a) => {
            row.type_name = format!("{}[]", t.name());
            match a {
                ScalarArray::Bool(v) => (row.kind, row.ab) = (kind::BOOL_ARRAY, v.clone()),
                ScalarArray::Int(v) => (row.kind, row.ai) = (kind::INT_ARRAY, v.clone()),
                ScalarArray::UInt(v) => (row.kind, row.au) = (kind::UINT_ARRAY, v.clone()),
                ScalarArray::Float(v) => (row.kind, row.af) = (kind::FLOAT_ARRAY, v.clone()),
                ScalarArray::Text(v) => (row.kind, row.as_) = (kind::STRING_ARRAY, v.clone()),
            }
        }
        PvData::Struct { id, fields } => {
            (row.kind, row.type_name, row.id) = (kind::STRUCT, "struct".into(), id.clone());
            out.push(row);
            for (n, v) in fields {
                push_rows(v, n, depth + 1, out);
            }
            return;
        }
        PvData::Union { id, selected } => {
            (row.kind, row.type_name, row.id) = (kind::UNION, "union".into(), id.clone());
            out.push(row);
            if let Some((n, v)) = selected {
                push_rows(v, n, depth + 1, out);
            }
            return;
        }
        PvData::Any(inner) => {
            (row.kind, row.type_name) = (kind::ANY, "any".into());
            out.push(row);
            if let Some(v) = inner {
                push_rows(v, "", depth + 1, out);
            }
            return;
        }
        PvData::StructArray { id, items } => {
            (row.kind, row.type_name, row.id) = (kind::STRUCT_ARRAY, "struct[]".into(), id.clone());
            out.push(row);
            for v in items {
                push_rows(v, "", depth + 1, out);
            }
            return;
        }
        PvData::UnionArray(items) | PvData::AnyArray(items) => {
            let union = matches!(data, PvData::UnionArray(_));
            row.kind = if union {
                kind::UNION_ARRAY
            } else {
                kind::ANY_ARRAY
            };
            row.type_name = if union { "union[]" } else { "any[]" }.into();
            out.push(row);
            for v in items {
                push_rows(v, "", depth + 1, out);
            }
            return;
        }
    }
    out.push(row);
}

fn fill_scalar(
    kind_: &mut u8,
    b: &mut bool,
    i: &mut i64,
    u: &mut u64,
    f: &mut f64,
    s: &mut String,
    v: &Scalar,
) {
    match v {
        Scalar::Bool(x) => (*kind_, *b) = (kind::BOOL, *x),
        Scalar::Int(x) => (*kind_, *i) = (kind::INT, *x),
        Scalar::UInt(x) => (*kind_, *u) = (kind::UINT, *x),
        Scalar::Float(x) => (*kind_, *f) = (kind::FLOAT, *x),
        Scalar::Text(x) => (*kind_, *s) = (kind::STRING, x.clone()),
    }
}

/// The leaves of `data` as fields to write, each path under `prefix`
/// (dotted). A scalar or an array is one field at `prefix` itself.
/// Structure arrays, union arrays and empty unions carry no leaves (a put
/// uses [`try_sets`], which refuses them). A union member's path is
/// `union->member`, as PVXS names it.
pub fn to_sets(prefix: &str, data: &PvData) -> Vec<FieldSet> {
    let mut out = Vec::new();
    push_sets(prefix, data, &mut out);
    out
}

fn join(prefix: &str, name: &str) -> String {
    match (prefix.is_empty(), name.is_empty()) {
        (true, _) => name.to_string(),
        (_, true) => prefix.to_string(),
        _ => format!("{prefix}.{name}"),
    }
}

fn push_sets(prefix: &str, data: &PvData, out: &mut Vec<FieldSet>) {
    match data {
        PvData::Scalar(_, v) => {
            let mut f = FieldSet {
                path: prefix.to_string(),
                ..Default::default()
            };
            fill_scalar(
                &mut f.kind,
                &mut f.b,
                &mut f.i,
                &mut f.u,
                &mut f.f,
                &mut f.s,
                v,
            );
            out.push(f);
        }
        PvData::Array(_, a) => {
            let mut f = FieldSet {
                path: prefix.to_string(),
                ..Default::default()
            };
            match a {
                ScalarArray::Bool(v) => (f.kind, f.ab) = (kind::BOOL_ARRAY, v.clone()),
                ScalarArray::Int(v) => (f.kind, f.ai) = (kind::INT_ARRAY, v.clone()),
                ScalarArray::UInt(v) => (f.kind, f.au) = (kind::UINT_ARRAY, v.clone()),
                ScalarArray::Float(v) => (f.kind, f.af) = (kind::FLOAT_ARRAY, v.clone()),
                ScalarArray::Text(v) => (f.kind, f.as_) = (kind::STRING_ARRAY, v.clone()),
            }
            out.push(f);
        }
        PvData::Struct { fields, .. } => {
            for (n, v) in fields {
                push_sets(&join(prefix, n), v, out);
            }
        }
        PvData::Union {
            selected: Some((n, v)),
            ..
        } => push_sets(&format!("{prefix}->{n}"), v, out),
        PvData::Any(Some(v)) => push_sets(prefix, v, out),
        _ => {}
    }
}

/// [`to_sets`] for a put: a part that cannot be written (a structure,
/// union or `any` array, an `any`, a union with nothing selected, a null)
/// is an error naming its path instead of being left out, and a value that
/// writes nothing is one too.
pub fn try_sets(prefix: &str, data: &PvData) -> Result<Vec<FieldSet>, String> {
    fn unwritable(prefix: &str, data: &PvData) -> Option<String> {
        let what = match data {
            PvData::StructArray { .. } => "a structure array",
            PvData::UnionArray(_) => "a union array",
            PvData::AnyArray(_) => "an any array",
            PvData::Any(_) => "an any",
            PvData::Union { selected: None, .. } => "a union with nothing selected",
            PvData::Null => "nothing",
            PvData::Struct { fields, .. } => {
                return fields
                    .iter()
                    .find_map(|(n, v)| unwritable(&join(prefix, n), v))
            }
            PvData::Union {
                selected: Some((n, v)),
                ..
            } => return unwritable(&format!("{prefix}->{n}"), v),
            PvData::Scalar(..) | PvData::Array(..) => return None,
        };
        let at = if prefix.is_empty() {
            "the value"
        } else {
            prefix
        };
        Some(format!("'{at}' cannot be written: it is {what}"))
    }
    if let Some(e) = unwritable(prefix, data) {
        return Err(e);
    }
    let sets = to_sets(prefix, data);
    if sets.is_empty() {
        let at = if prefix.is_empty() {
            "the value"
        } else {
            prefix
        };
        return Err(format!("'{at}' cannot be written: it holds no field"));
    }
    Ok(sets)
}

// ── pvRequest field selection ─────────────────────────────────────────────

/// The `field(...)` paths of a pvRequest (`field(value,display.units)`);
/// none when it names no fields.
fn request_paths(request: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = request;
    while let Some(i) = rest.find("field(") {
        let after = &rest[i + "field(".len()..];
        let Some(end) = after.find(')') else { break };
        out.extend(
            after[..end]
                .split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_string),
        );
        rest = &after[end + 1..];
    }
    out
}

/// `data` with only the fields a pvRequest's `field(...)` names (a dotted
/// path keeps its parents with just that member); a request naming no
/// fields keeps everything. Applied client-side: PVXS replies carry the
/// full type.
pub fn select_fields(data: &PvData, request: &str) -> PvData {
    let paths = request_paths(request);
    if paths.is_empty() {
        return data.clone();
    }
    let parts: Vec<Vec<&str>> = paths.iter().map(|p| p.split('.').collect()).collect();
    keep(
        data,
        &parts.iter().map(|p| p.as_slice()).collect::<Vec<_>>(),
    )
}

fn keep(data: &PvData, paths: &[&[&str]]) -> PvData {
    // a path that ends here keeps all of this value
    if paths.iter().any(|p| p.is_empty()) {
        return data.clone();
    }
    match data {
        PvData::Struct { id, fields } => PvData::Struct {
            id: id.clone(),
            fields: fields
                .iter()
                .filter_map(|(n, v)| {
                    let sub: Vec<&[&str]> = paths
                        .iter()
                        .filter(|p| p[0] == n)
                        .map(|p| &p[1..])
                        .collect();
                    (!sub.is_empty()).then(|| (n.clone(), keep(v, &sub)))
                })
                .collect(),
        },
        other => other.clone(),
    }
}

// ── reading a tree ────────────────────────────────────────────────────────

/// Array elements a summary shows before `…`.
const SUMMARY_ELEMENTS: usize = 8;

fn scalar_text(v: &Scalar) -> String {
    match v {
        Scalar::Bool(x) => x.to_string(),
        Scalar::Int(x) => x.to_string(),
        Scalar::UInt(x) => x.to_string(),
        Scalar::Float(x) => format!("{x}"),
        Scalar::Text(x) => x.clone(),
    }
}

impl PvData {
    /// The member at a dotted path: structure fields and a union's
    /// selected member by name, a structure array's element by index; an
    /// `any` is looked through. `""` is this value.
    pub fn at(&self, path: &str) -> Option<&PvData> {
        if let PvData::Any(Some(inner)) = self {
            return inner.at(path);
        }
        if path.is_empty() {
            return Some(self);
        }
        let (head, rest) = path.split_once('.').unwrap_or((path, ""));
        match self {
            PvData::Struct { fields, .. } => fields
                .iter()
                .find(|(n, _)| n == head)
                .and_then(|(_, v)| v.at(rest)),
            PvData::Union {
                selected: Some((n, v)),
                ..
            } if n == head => v.at(rest),
            PvData::StructArray { items, .. }
            | PvData::UnionArray(items)
            | PvData::AnyArray(items) => head
                .parse::<usize>()
                .ok()
                .and_then(|k| items.get(k))
                .and_then(|v| v.at(rest)),
            _ => None,
        }
    }

    /// One line: a scalar's value, `[n] a, b, …` for an array,
    /// `{n fields}` for a structure, `(none)` for an empty union.
    pub fn summary(&self) -> String {
        match self {
            PvData::Null => String::new(),
            PvData::Scalar(_, v) => scalar_text(v),
            PvData::Array(_, a) => {
                let n = a.len();
                let shown: Vec<String> = (0..n.min(SUMMARY_ELEMENTS))
                    .filter_map(|i| a.get(i).map(|v| scalar_text(&v)))
                    .collect();
                let more = if n > SUMMARY_ELEMENTS { ", …" } else { "" };
                if n == 0 {
                    "[0]".to_string()
                } else {
                    format!("[{n}] {}{more}", shown.join(", "))
                }
            }
            PvData::Struct { fields, .. } => match fields.len() {
                1 => "{1 field}".to_string(),
                n => format!("{{{n} fields}}"),
            },
            PvData::Union { selected: None, .. } | PvData::Any(None) => "(none)".into(),
            PvData::Union {
                selected: Some((n, v)),
                ..
            } => format!("{n}: {}", v.summary()),
            PvData::Any(Some(v)) => v.summary(),
            PvData::StructArray { items, .. }
            | PvData::UnionArray(items)
            | PvData::AnyArray(items) => format!("[{}] {{…}}", items.len()),
        }
    }

    /// The tree as text, a line per member, two spaces a level: a leaf
    /// `name: summary`, a structure `name:` then its members.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        match self {
            PvData::Struct { fields, .. } => {
                for (n, v) in fields {
                    v.push_lines(n, 0, &mut out);
                }
            }
            other => out.push(other.summary()),
        }
        out
    }

    fn push_lines(&self, name: &str, depth: usize, out: &mut Vec<String>) {
        let pad = "  ".repeat(depth);
        match self {
            PvData::Struct { fields, .. } => {
                out.push(format!("{pad}{name}:"));
                for (n, v) in fields {
                    v.push_lines(n, depth + 1, out);
                }
            }
            PvData::Union {
                selected: Some((n, v)),
                ..
            } => {
                out.push(format!("{pad}{name}:"));
                v.push_lines(n, depth + 1, out);
            }
            PvData::Any(Some(v)) => v.push_lines(name, depth, out),
            PvData::StructArray { items, .. }
            | PvData::UnionArray(items)
            | PvData::AnyArray(items) => {
                out.push(format!("{pad}{name}: [{}]", items.len()));
                for (i, v) in items.iter().enumerate() {
                    v.push_lines(&format!("[{i}]"), depth + 1, out);
                }
            }
            other => out.push(format!("{pad}{name}: {}", other.summary())),
        }
    }

    /// The type of this value (from its own shape).
    pub fn type_of(&self) -> PvType {
        type_from_rows(&rows_of(self)).expect("rows of a value are a tree")
    }

    /// A number: a numeric scalar, or a structure's `value`.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            PvData::Scalar(_, Scalar::Int(x)) => Some(*x as f64),
            PvData::Scalar(_, Scalar::UInt(x)) => Some(*x as f64),
            PvData::Scalar(_, Scalar::Float(x)) => Some(*x),
            PvData::Scalar(_, Scalar::Bool(x)) => Some(f64::from(u8::from(*x))),
            PvData::Struct { .. } => self.at("value").and_then(PvData::as_f64),
            PvData::Any(Some(v)) => v.as_f64(),
            _ => None,
        }
    }
}

impl From<PvValue> for PvData {
    fn from(v: PvValue) -> PvData {
        match v {
            PvValue::Double(x) => PvData::Scalar(ScalarType::F64, Scalar::Float(x)),
            PvValue::Long(x) => PvData::Scalar(ScalarType::I32, Scalar::Int(i64::from(x))),
            PvValue::String(x) => PvData::Scalar(ScalarType::Str, Scalar::Text(x)),
            PvValue::Enum { index, choices } => PvData::Struct {
                id: "enum_t".into(),
                fields: vec![
                    (
                        "index".into(),
                        PvData::Scalar(ScalarType::I32, Scalar::Int(i64::from(index))),
                    ),
                    (
                        "choices".into(),
                        PvData::Array(ScalarType::Str, ScalarArray::Text(choices)),
                    ),
                ],
            },
            PvValue::DoubleArray(x) => PvData::Array(ScalarType::F64, ScalarArray::Float(x)),
            PvValue::LongArray(x) => PvData::Array(
                ScalarType::I32,
                ScalarArray::Int(x.into_iter().map(i64::from).collect()),
            ),
            PvValue::StringArray(x) => PvData::Array(ScalarType::Str, ScalarArray::Text(x)),
            PvValue::Table(t) => PvData::Struct {
                id: "epics:nt/NTTable:1.0".into(),
                fields: vec![
                    (
                        "labels".into(),
                        PvData::Array(ScalarType::Str, ScalarArray::Text(t.labels)),
                    ),
                    (
                        "value".into(),
                        PvData::Struct {
                            id: String::new(),
                            fields: t
                                .names
                                .into_iter()
                                .zip(t.columns)
                                .map(|(n, c)| {
                                    let a = match c {
                                        Column::Int(v) => {
                                            PvData::Array(ScalarType::I64, ScalarArray::Int(v))
                                        }
                                        Column::Float(v) => {
                                            PvData::Array(ScalarType::F64, ScalarArray::Float(v))
                                        }
                                        Column::Text(v) => {
                                            PvData::Array(ScalarType::Str, ScalarArray::Text(v))
                                        }
                                    };
                                    (n, a)
                                })
                                .collect(),
                        },
                    ),
                ],
            },
        }
    }
}

#[cfg(test)]
#[path = "data_tests.rs"]
mod tests;
