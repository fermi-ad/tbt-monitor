//! Staging for one array setting (a node's `GAIN[8]` or `DELAY[8]`, the
//! closed-orbit windows): stage elements, then the whole array is written, the
//! staged ones merged over the readback as it stands then. Nothing is sent while
//! staging.

use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Element {
    F32,
    I32,
    U32,
}

/// `v` as an element of type `e` holds it: float32-rounded for `F32`.
pub fn element_value(e: Element, v: f64) -> f64 {
    if e == Element::F32 {
        f64::from(v as f32)
    } else {
        v
    }
}

/// Whether `readback` holds exactly `written`, each element as its type stores
/// it (a gain written as 1.01 reads back as float32 1.0099999904...).
pub fn array_matches(e: Element, readback: Option<&[f64]>, written: &[f64]) -> bool {
    let Some(rb) = readback else {
        return false;
    };
    rb.len() == written.len()
        && rb
            .iter()
            .zip(written)
            .all(|(r, w)| *r == element_value(e, *w))
}

#[derive(Debug, Clone)]
pub struct ArrayEdit {
    pub element: Element,
    pub staged: BTreeMap<usize, f64>,
}

impl ArrayEdit {
    pub fn new(element: Element) -> Self {
        Self {
            element,
            staged: BTreeMap::new(),
        }
    }

    /// Stages `text` at `index`; returns why it is refused. Empty un-stages.
    pub fn stage(&mut self, index: usize, text: &str) -> Option<String> {
        let t = text.trim();
        if t.is_empty() {
            self.staged.remove(&index);
            return None;
        }
        let v = match t.parse::<f64>() {
            Ok(v) if v.is_finite() => v,
            _ => return Some("not a number".into()),
        };
        if self.element != Element::F32 {
            if v != v.round() {
                return Some("whole numbers only".into());
            }
            let (lo, hi, name) = if self.element == Element::I32 {
                (-2147483648.0, 2147483647.0, "int32")
            } else {
                (0.0, 4294967295.0, "uint32")
            };
            if v < lo || v > hi {
                return Some(format!("out of the {name} range"));
            }
        }
        self.staged.insert(index, v);
        None
    }

    /// `readback` with the staged elements in their places.
    pub fn merged(&self, readback: &[f64]) -> Vec<f64> {
        readback
            .iter()
            .enumerate()
            .map(|(i, v)| self.staged.get(&i).copied().unwrap_or(*v))
            .collect()
    }

    pub fn clear(&mut self) {
        self.staged.clear();
    }
}
