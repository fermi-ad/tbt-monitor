use std::fmt;
use std::time::SystemTime;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PvKey {
    name: String,
}

impl PvKey {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Split a Phoebus-style field path, `CHANNEL/FIELD/SUB`, into the channel
    /// to monitor and the dotted prefix its fields decode under (`FIELD.SUB.`).
    /// A plain name has an empty prefix. PV names never contain '/'.
    pub fn channel_and_prefix(&self) -> (&str, String) {
        match self.name.split_once('/') {
            Some((channel, path)) => (channel, format!("{}.", path.replace('/', "."))),
            None => (&self.name, String::new()),
        }
    }

    pub fn parse(s: &str) -> Result<Self, PvKeyParseError> {
        if let Some(rest) = s.strip_prefix("pva://") {
            return Ok(Self::new(rest));
        }
        if s.contains("://") {
            return Err(PvKeyParseError::UnknownScheme(s.to_string()));
        }
        Ok(Self::new(s))
    }
}

impl fmt::Display for PvKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "pva://{}", self.name)
    }
}

#[derive(Debug, Error)]
pub enum PvKeyParseError {
    #[error("unknown PV scheme in {0:?}")]
    UnknownScheme(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    NoAlarm,
    Minor,
    Major,
    Invalid,
}

impl Severity {
    pub fn from_i32(v: i32) -> Self {
        match v {
            0 => Severity::NoAlarm,
            1 => Severity::Minor,
            2 => Severity::Major,
            _ => Severity::Invalid,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PvStatus {
    Connected,
    Disconnected,
    NeverConnected,
    TypeUnsupported,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PvValue {
    Double(f64),
    Long(i32),
    String(String),
    Enum { index: i16, choices: Vec<String> },
    DoubleArray(Vec<f64>),
    LongArray(Vec<i32>),
    StringArray(Vec<String>),
    Table(Table),
}

/// One NTTable column. Integer columns of any width up to int64 decode exactly.
#[derive(Debug, Clone, PartialEq)]
pub enum Column {
    Int(Vec<i64>),
    Float(Vec<f64>),
    Text(Vec<String>),
}

impl Column {
    pub fn len(&self) -> usize {
        match self {
            Column::Int(v) => v.len(),
            Column::Float(v) => v.len(),
            Column::Text(v) => v.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// The cell at `row` as display text; empty past the end of the column.
    pub fn cell(&self, row: usize) -> String {
        match self {
            Column::Int(v) => v.get(row).map(|x| x.to_string()),
            Column::Float(v) => v.get(row).map(|x| format!("{x}")),
            Column::Text(v) => v.get(row).cloned(),
        }
        .unwrap_or_default()
    }
}

/// An NTTable: `labels` are the display headings, `names` the `value` member
/// names, one `Column` per name in wire order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    pub labels: Vec<String>,
    pub names: Vec<String>,
    pub columns: Vec<Column>,
}

impl Table {
    pub fn rows(&self) -> usize {
        self.columns.iter().map(Column::len).max().unwrap_or(0)
    }
    /// The heading for column `i`: its label, or its member name if unlabelled.
    pub fn heading(&self, i: usize) -> &str {
        self.labels
            .get(i)
            .filter(|l| !l.is_empty())
            .or_else(|| self.names.get(i))
            .map(String::as_str)
            .unwrap_or("")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PvType {
    Double,
    Long,
    String,
    Enum,
    DoubleArray,
    LongArray,
    StringArray,
    Table,
}

impl PvValue {
    pub fn pv_type(&self) -> PvType {
        match self {
            PvValue::Double(_) => PvType::Double,
            PvValue::Long(_) => PvType::Long,
            PvValue::String(_) => PvType::String,
            PvValue::Enum { .. } => PvType::Enum,
            PvValue::DoubleArray(_) => PvType::DoubleArray,
            PvValue::LongArray(_) => PvType::LongArray,
            PvValue::StringArray(_) => PvType::StringArray,
            PvValue::Table(_) => PvType::Table,
        }
    }

    /// Try to read this value as an f64 for plotting. Double → exact;
    /// Long → cast; others → None.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            PvValue::Double(v) => Some(*v),
            PvValue::Long(v) => Some(*v as f64),
            _ => None,
        }
    }
}

impl fmt::Display for PvValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PvValue::Double(v) => write!(f, "{v}"),
            PvValue::Long(v) => write!(f, "{v}"),
            PvValue::String(s) => write!(f, "{s}"),
            PvValue::Enum { index, choices } => match choices.get(*index as usize) {
                Some(label) => write!(f, "{label} ({index})"),
                None => write!(f, "<enum:{index}>"),
            },
            PvValue::DoubleArray(a) => fmt_array(f, a, |v| format!("{v}")),
            PvValue::LongArray(a) => fmt_array(f, a, |v| format!("{v}")),
            PvValue::StringArray(a) => fmt_array(f, a, |v| v.clone()),
            PvValue::Table(t) => write!(f, "table {}x{}", t.rows(), t.columns.len()),
        }
    }
}

fn fmt_array<T>(f: &mut fmt::Formatter<'_>, a: &[T], show: impl Fn(&T) -> String) -> fmt::Result {
    const MAX: usize = 20;
    write!(f, "{{{}}}", a.len())?;
    f.write_str("[")?;
    let take = a.len().min(MAX);
    let mut first = true;
    for v in &a[..take] {
        if !first {
            f.write_str(", ")?;
        }
        first = false;
        f.write_str(&show(v))?;
    }
    if a.len() > MAX {
        f.write_str(", \u{2026}")?;
    }
    f.write_str("]")
}

#[derive(Debug, Clone)]
pub struct PvUpdate {
    pub key: PvKey,
    pub status: PvStatus,
    pub value: Option<PvValue>,
    pub ts: Option<SystemTime>,
    pub sevr: Severity,
    // Metadata fields, populated from NTScalar / NTEnum sub-structures when present.
    pub alarm_status: Option<i32>,
    pub alarm_message: Option<String>,
    pub units: Option<String>,
    pub description: Option<String>,
    pub precision: Option<i32>,
    pub display_low: Option<f64>,
    pub display_high: Option<f64>,
    pub control_low: Option<f64>,
    pub control_high: Option<f64>,
    // timeStamp
    pub timestamp_user_tag: Option<i32>,
    // display.form (NTScalar's display "format" enum: Default/String/Binary/Decimal/Hex/Exp/Eng)
    pub display_form_index: Option<i32>,
    pub display_form_choices: Option<Vec<String>>,
    // control
    pub control_min_step: Option<f64>,
    // valueAlarm thresholds (NaN allowed; None means absent from wire)
    pub value_alarm_low_alarm_limit: Option<f64>,
    pub value_alarm_low_warning_limit: Option<f64>,
    pub value_alarm_high_warning_limit: Option<f64>,
    pub value_alarm_high_alarm_limit: Option<f64>,
    // valueAlarm severities
    pub value_alarm_low_alarm_severity: Option<i32>,
    pub value_alarm_low_warning_severity: Option<i32>,
    pub value_alarm_high_warning_severity: Option<i32>,
    pub value_alarm_high_alarm_severity: Option<i32>,
    pub value_alarm_hysteresis: Option<f64>,
    /// The whole value (or a field path's sub-tree), on a full subscription
    /// only (`PvaClient::subscribe_full`); `None` on a plain one and on a
    /// synthesized status update.
    pub data: Option<crate::data::PvData>,
}

impl Default for PvUpdate {
    fn default() -> Self {
        Self {
            key: PvKey::new(""),
            status: PvStatus::NeverConnected,
            value: None,
            ts: None,
            sevr: Severity::NoAlarm,
            alarm_status: None,
            alarm_message: None,
            units: None,
            description: None,
            precision: None,
            display_low: None,
            display_high: None,
            control_low: None,
            control_high: None,
            timestamp_user_tag: None,
            display_form_index: None,
            display_form_choices: None,
            control_min_step: None,
            value_alarm_low_alarm_limit: None,
            value_alarm_low_warning_limit: None,
            value_alarm_high_warning_limit: None,
            value_alarm_high_alarm_limit: None,
            value_alarm_low_alarm_severity: None,
            value_alarm_low_warning_severity: None,
            value_alarm_high_warning_severity: None,
            value_alarm_high_alarm_severity: None,
            value_alarm_hysteresis: None,
            data: None,
        }
    }
}

#[derive(Debug, Clone, Error)]
pub enum PutError {
    #[error("not connected")]
    NotConnected,
    #[error("type mismatch: expected {expected:?}, got {got:?}")]
    TypeMismatch { expected: PvType, got: PvType },
    #[error("write access denied")]
    WriteAccessDenied,
    #[error("timed out after {0:?}")]
    Timeout(std::time::Duration),
    #[error("library error: {0}")]
    LibraryError(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pv_key_roundtrips_through_string() {
        let k = PvKey::new("SR:CURRENT");
        assert_eq!(k.to_string(), "pva://SR:CURRENT");
        assert_eq!(PvKey::parse("pva://SR:CURRENT").unwrap(), k);
    }

    #[test]
    fn pv_key_accepts_bare_name() {
        let k = PvKey::parse("SR:CURRENT").unwrap();
        assert_eq!(k.name(), "SR:CURRENT");
    }

    #[test]
    fn proxy_field_selector_keeps_the_complete_channel_name() {
        for project in ["", "SL:INST:ICM:XRM:"] {
            let channel = format!("{project}APP:acq2206_597:SMPL");
            let key = PvKey::parse(&format!("pva://{channel}/NSAM")).unwrap();
            assert_eq!(key.channel_and_prefix(), (channel.as_str(), "NSAM.".into()));
        }
    }

    #[test]
    fn pv_key_rejects_unknown_scheme() {
        assert!(matches!(
            PvKey::parse("http://x"),
            Err(PvKeyParseError::UnknownScheme(_))
        ));
    }

    #[test]
    fn severity_orders_no_alarm_below_invalid() {
        use Severity::*;
        assert!(NoAlarm < Minor && Minor < Major && Major < Invalid);
    }

    #[test]
    fn pv_value_scalar_display() {
        assert_eq!(PvValue::Double(3.14).to_string(), "3.14");
        assert_eq!(PvValue::Long(42).to_string(), "42");
        assert_eq!(PvValue::String("ok".into()).to_string(), "ok");
    }

    #[test]
    fn pv_value_array_display_truncates() {
        let v = PvValue::DoubleArray(vec![1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(v.to_string(), "{5}[1, 2, 3, 4, 5]");
        let v = PvValue::DoubleArray((0..50).map(|i| i as f64).collect());
        let s = v.to_string();
        assert!(s.starts_with("{50}[0, 1, 2"));
        assert!(s.ends_with("…]"));
    }

    #[test]
    fn pv_type_of_returns_expected_variant() {
        assert_eq!(PvValue::Double(0.0).pv_type(), PvType::Double);
        assert_eq!(PvValue::DoubleArray(vec![]).pv_type(), PvType::DoubleArray);
    }

    #[test]
    fn pv_update_connected_carries_value() {
        let now = SystemTime::now();
        let u = PvUpdate {
            key: PvKey::new("X"),
            status: PvStatus::Connected,
            value: Some(PvValue::Double(1.0)),
            ts: Some(now),
            sevr: Severity::NoAlarm,
            ..Default::default()
        };
        assert_eq!(u.status, PvStatus::Connected);
        assert!(u.value.is_some());
    }

    #[test]
    fn severity_from_i32_maps_known_values() {
        assert_eq!(Severity::from_i32(0), Severity::NoAlarm);
        assert_eq!(Severity::from_i32(1), Severity::Minor);
        assert_eq!(Severity::from_i32(2), Severity::Major);
        assert_eq!(Severity::from_i32(3), Severity::Invalid);
        assert_eq!(Severity::from_i32(99), Severity::Invalid);
    }

    #[test]
    fn put_error_display_has_useful_message() {
        let e = PutError::TypeMismatch {
            expected: PvType::Double,
            got: PvType::String,
        };
        let s = format!("{e}");
        assert!(s.contains("type mismatch"));
        assert!(s.contains("Double"));
    }

    #[test]
    fn as_f64_handles_double_long_and_others() {
        assert_eq!(PvValue::Double(2.5).as_f64(), Some(2.5));
        assert_eq!(PvValue::Long(7).as_f64(), Some(7.0));
        assert_eq!(PvValue::String("x".into()).as_f64(), None);
    }
}
