//! A staged, schema-independent settings editor. Every leaf (including arrays)
//! is reachable with the keyboard, and uses JSON syntax to retain its wire type.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone, Debug)]
pub struct Field {
    pub path: String,
    pub value: Value,
}

fn child_path(path: &str, key: &str) -> String {
    let name = key.replace('~', "~0").replace('/', "~1");
    format!("{path}/{name}")
}

pub fn fields(value: &Value) -> Vec<Field> {
    fn walk(value: &Value, path: String, out: &mut Vec<Field>) {
        match value {
            Value::Object(map) if !map.is_empty() => {
                for (k, v) in map {
                    walk(v, child_path(&path, k), out);
                }
            }
            _ => out.push(Field {
                path,
                value: value.clone(),
            }),
        }
    }
    let mut out = Vec::new();
    walk(value, String::new(), &mut out);
    // Common controls first; every remaining expert control stays reachable.
    out.sort_by_key(|f| (priority(&f.path), f.path.clone()));
    out
}

fn priority(path: &str) -> u8 {
    if [
        "window",
        "hop",
        "start_turn",
        "end_turn",
        "band",
        "minimum",
        "min_bpms",
        "threshold",
    ]
    .iter()
    .any(|p| path.contains(p))
    {
        0
    } else {
        1
    }
}

#[derive(Clone, Debug)]
pub struct TextEdit {
    pub path: String,
    pub text: String,
    /// A byte boundary in UTF-8 text.
    pub cursor: usize,
}

impl TextEdit {
    pub fn insert(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    pub fn key(&mut self, key: &KeyEvent) {
        match key.code {
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.text.clear();
                self.cursor = 0;
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.insert(&c.to_string())
            }
            KeyCode::Left => {
                self.cursor = self.text[..self.cursor]
                    .char_indices()
                    .next_back()
                    .map_or(0, |(i, _)| i)
            }
            KeyCode::Right => {
                self.cursor += self.text[self.cursor..]
                    .chars()
                    .next()
                    .map_or(0, char::len_utf8)
            }
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Backspace if self.cursor > 0 => {
                let p = self.text[..self.cursor]
                    .char_indices()
                    .next_back()
                    .unwrap()
                    .0;
                self.text.drain(p..self.cursor);
                self.cursor = p;
            }
            KeyCode::Delete if self.cursor < self.text.len() => {
                let end = self.cursor + self.text[self.cursor..].chars().next().unwrap().len_utf8();
                self.text.drain(self.cursor..end);
            }
            _ => {}
        }
    }
}

#[derive(Default)]
pub struct Editor {
    pub open: bool,
    pub base_revision: Option<u64>,
    // Keep the edit base independently of live SPEC, which goes away when
    // the editor closes and can be changed by another client in the meantime.
    base_spec: Option<Value>,
    pub staged: Option<Value>,
    /// A shortcut clicked before the settings monitors delivered SPEC.
    pub(super) requested_path: Option<&'static str>,
    pub cursor: usize,
    pub scroll: usize,
    pub editing: Option<TextEdit>,
    pub error: Option<String>,
}

impl Editor {
    pub fn load(&mut self, revision: u64, spec: &Value) {
        self.base_revision = Some(revision);
        self.base_spec = Some(spec.clone());
        self.staged = Some(spec.clone());
        self.editing = None;
        self.error = None;
    }

    pub fn has_edits(&self) -> bool {
        self.staged != self.base_spec
    }

    pub fn conflicts(&self, accepted: &super::transport::AcceptedSpec) -> bool {
        self.base_revision.is_some_and(|rev| {
            rev != accepted.revision || self.base_spec.as_ref() != Some(&accepted.spec)
        })
    }

    pub fn clear_clean_draft(&mut self) {
        if self.editing.is_none() && !self.has_edits() {
            self.base_revision = None;
            self.base_spec = None;
            self.staged = None;
        }
    }

    pub fn focus_requested(&mut self, editable: bool) {
        let Some(path) = self.requested_path.take() else {
            return;
        };
        if let Some(i) = self.rows().iter().position(|f| f.path == path) {
            self.cursor = i;
            if editable {
                self.start_edit();
            }
        } else {
            self.error = Some(format!("Field {path} is absent from accepted SPEC"));
        }
    }

    pub fn rows(&self) -> Vec<Field> {
        self.staged.as_ref().map(fields).unwrap_or_default()
    }

    pub fn move_by(&mut self, d: isize) {
        let max = self.rows().len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(d).min(max);
    }

    pub fn start_edit(&mut self) {
        if let Some(field) = self.rows().get(self.cursor) {
            let text = field.value.to_string();
            self.editing = Some(TextEdit {
                path: field.path.clone(),
                cursor: text.len(),
                text,
            });
            self.error = None;
        }
    }

    pub fn accept_edit(&mut self) -> bool {
        let Some(edit) = self.editing.as_ref() else {
            return false;
        };
        let mut value = match serde_json::from_str::<Value>(&edit.text) {
            Ok(v) => v,
            Err(e) => {
                self.error = Some(format!("Invalid JSON: {e}"));
                return false;
            }
        };
        if let Some(target) = self.staged.as_mut().and_then(|s| s.pointer_mut(&edit.path)) {
            // The server defines this nullable control as Option<f64>. A
            // null readback carries no number type for an integer input.
            if target.is_null() && edit.path == "/quality/beam_threshold_override" {
                preserve_float_types(&mut value, &Value::from(0.0));
            } else {
                preserve_float_types(&mut value, target);
            }
            *target = value;
            self.editing = None;
            self.error = None;
            true
        } else {
            false
        }
    }

    pub fn changed_paths(&self, accepted: &Value) -> Vec<String> {
        fn walk(
            path: String,
            before: Option<&Value>,
            after: Option<&Value>,
            changes: &mut Vec<String>,
        ) {
            if before == after {
                return;
            }
            if let (Some(Value::Object(old)), Some(Value::Object(new))) = (before, after) {
                let keys: BTreeSet<_> = old.keys().chain(new.keys()).collect();
                for k in keys {
                    walk(child_path(&path, k), old.get(k), new.get(k), changes);
                }
            } else {
                changes.push(path);
            }
        }
        let mut changes = Vec::new();
        if let Some(staged) = &self.staged {
            walk(String::new(), Some(accepted), Some(staged), &mut changes);
        }
        changes
    }
}

/// The server canonicalizes f64 fields to JSON floats (2.0, not 2).
/// Keep that wire type when an operator enters an integer for a float control,
/// so a matching canonical readback remains equal to the submitted request.
fn preserve_float_types(value: &mut Value, template: &Value) {
    match (value, template) {
        (Value::Number(value), Value::Number(template)) if template.is_f64() => {
            if let Some(v) = value.as_f64().and_then(serde_json::Number::from_f64) {
                *value = v;
            }
        }
        (Value::Array(values), Value::Array(templates)) => {
            for (v, t) in values.iter_mut().zip(templates) {
                preserve_float_types(v, t);
            }
        }
        _ => {}
    }
}
