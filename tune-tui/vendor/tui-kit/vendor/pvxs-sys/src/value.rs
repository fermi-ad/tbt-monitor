// Copyright 2026 Tine Zata
// SPDX-License-Identifier: MPL-2.0
use cxx::UniquePtr;
use std::fmt;

use crate::{bridge, Result};

/// A PVAccess value container
///
/// Represents a structured data value returned from PVXS operations.
/// Values have a hierarchical structure with named fields.
///
/// # Field Access
///
/// Values are accessed by field name. Common fields include:
/// - `"value"`: The primary data value
/// - `"alarm.severity"`: Alarm severity level
/// - `"alarm.status"`: Alarm status code
/// - `"timeStamp.secondsPastEpoch"`: Timestamp seconds
///
/// # Example
///
/// ```no_run
/// # use pvxs_sys::{Context, Value};
/// # let mut ctx = Context::from_env().unwrap();
/// let value: Value = ctx.get("my:pv:name", 5.0).unwrap();
///
/// // Access different field types
/// let v = value.get_field_double("value").unwrap();
/// let severity = value.get_field_int32("alarm.severity").unwrap();
/// ```
pub struct Value {
    pub(crate) inner: UniquePtr<bridge::ValueWrapper>,
}

impl Value {
    /// The whole value as pre-order rows (type and data of every field).
    pub fn rows(&self) -> Vec<crate::bridge::FieldRow> {
        crate::bridge::value_walk(&self.inner)
    }

    /// Check if this value is valid
    ///
    /// Returns `false` if the value is empty or uninitialized.
    pub fn is_valid(&self) -> bool {
        bridge::value_is_valid(&self.inner)
    }

    /// Get a field value as a double
    ///
    /// # Errors
    ///
    /// Returns an error if the field doesn't exist or cannot be
    /// converted to a double.
    pub fn get_field_double(&self, field_name: &str) -> Result<f64> {
        Ok(bridge::value_get_field_double(
            &self.inner,
            field_name.to_string(),
        )?)
    }

    /// Get a field value as an i32
    ///
    /// # Errors
    ///
    /// Returns an error if the field doesn't exist or cannot be
    /// converted to an i32.
    pub fn get_field_int32(&self, field_name: &str) -> Result<i32> {
        Ok(bridge::value_get_field_int32(
            &self.inner,
            field_name.to_string(),
        )?)
    }

    /// Get a field value as a String
    ///
    /// # Errors
    ///
    /// Returns an error if the field doesn't exist or cannot be
    /// converted to a string.
    pub fn get_field_string(&self, field_name: &str) -> Result<String> {
        Ok(bridge::value_get_field_string(
            &self.inner,
            field_name.to_string(),
        )?)
    }

    /// Get a field value as a enum
    ///
    /// # Errors
    ///
    /// Returns an error if the field doesn't exist or cannot be
    /// converted to a enum.
    pub fn get_field_enum(&self, field_name: &str) -> Result<i16> {
        Ok(bridge::value_get_field_enum(
            &self.inner,
            field_name.to_string(),
        )?)
    }

    /// Get a field value as an array of doubles
    ///
    /// Extracts a field containing an array of double-precision floating point values.
    /// Commonly used for waveform data, measurement arrays, or multi-point setpoints.
    ///
    /// # Arguments
    ///
    /// * `field_name` - The field path (e.g., "value", "waveform.data")
    ///
    /// # Errors
    ///
    /// Returns an error if the field doesn't exist or cannot be
    /// converted to an array of doubles.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use pvxs_sys::Context;
    /// # let mut ctx = Context::from_env().unwrap();
    /// let value = ctx.get("waveform:double:pv", 5.0).unwrap();
    /// let array = value.get_field_double_array("value").unwrap();
    /// println!("Double array length: {}", array.len());
    /// for (i, val) in array.iter().enumerate().take(5) {
    ///     println!("  [{}] = {}", i, val);
    /// }
    /// ```
    pub fn get_field_double_array(&self, field_name: &str) -> Result<Vec<f64>> {
        Ok(bridge::value_get_field_double_array(
            &self.inner,
            field_name.to_string(),
        )?)
    }

    /// Get a field value as an array of int32
    ///
    /// Extracts a field containing an array of 32-bit signed integers.
    /// Often used for status arrays, configuration parameters, or indexed data.
    ///
    /// # Arguments
    ///
    /// * `field_name` - The field path (e.g., "value", "status.codes")
    ///
    /// # Errors
    ///
    /// Returns an error if the field doesn't exist or cannot be
    /// converted to an array of int32.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use pvxs_sys::Context;
    /// # let mut ctx = Context::from_env().unwrap();
    /// let value = ctx.get("array:int32:pv", 5.0).unwrap();
    /// let array = value.get_field_int32_array("value").unwrap();
    /// println!("Int32 array length: {}", array.len());
    /// for (i, val) in array.iter().enumerate().take(5) {
    ///     println!("  [{}] = {}", i, val);
    /// }
    /// ```
    pub fn get_field_int32_array(&self, field_name: &str) -> Result<Vec<i32>> {
        Ok(bridge::value_get_field_int32_array(
            &self.inner,
            field_name.to_string(),
        )?)
    }

    /// NDDataType_t code of the NTNDArray `value` union's selected member,
    /// or -1 when nothing is selected.
    ///
    /// Upstream `pvxs-sys` has no way to reach this: its typed array accessors
    /// cover f64/i32/String only, so an image NTNDArray is invisible.
    pub fn get_ntndarray_data_type(&self) -> Result<i32> {
        Ok(bridge::value_get_ntndarray_data_type(&self.inner)?)
    }

    /// Raw payload of the NTNDArray `value` union, in host byte order.
    ///
    /// Returned as bytes rather than element-converted, so a 5 MP Mono8 frame
    /// stays 5 MB instead of becoming 40 MB of `f64`.
    pub fn get_ntndarray_bytes(&self) -> Result<Vec<u8>> {
        Ok(bridge::value_get_ntndarray_bytes(&self.inner)?)
    }

    /// Number of entries in the NTNDArray `dimension` array.
    pub fn get_ntndarray_ndim(&self) -> Result<i32> {
        Ok(bridge::value_get_ntndarray_ndim(&self.inner)?)
    }

    /// `dimension[index].size`, or -1 when out of range.
    pub fn get_ntndarray_dim_size(&self, index: i32) -> Result<i32> {
        Ok(bridge::value_get_ntndarray_dim_size(&self.inner, index)?)
    }

    /// Get any integer array field as `i64`, element-converted. Exact for
    /// every integer width up to int64, unlike `get_field_double_array`.
    pub fn get_field_int64_array(&self, field_name: &str) -> Result<Vec<i64>> {
        Ok(bridge::value_get_field_int64_array(
            &self.inner,
            field_name.to_string(),
        )?)
    }

    /// Names of a structure field's immediate members; `""` is the top level.
    pub fn get_field_member_names(&self, field_name: &str) -> Result<Vec<String>> {
        Ok(bridge::value_get_field_member_names(
            &self.inner,
            field_name.to_string(),
        )?)
    }

    /// PVA type name of a field, e.g. `"int64_t[]"`, `"float[]"`, `"string[]"`.
    pub fn get_field_type_name(&self, field_name: &str) -> Result<String> {
        Ok(bridge::value_get_field_type_name(
            &self.inner,
            field_name.to_string(),
        )?)
    }

    /// Get a field value as an array of strings
    ///
    /// Extracts a field containing an array of string values.
    /// Commonly used for enum choices, device names, status messages, or text lists.
    ///
    /// # Arguments
    ///
    /// * `field_name` - The field path (e.g., "value.choices", "devices.names")
    ///
    /// # Errors
    ///
    /// Returns an error if the field doesn't exist or cannot be
    /// converted to an array of strings.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use pvxs_sys::Context;
    /// # let mut ctx = Context::from_env().unwrap();
    /// // Get enum choices for an NTEnum PV
    /// let value = ctx.get("enum:pv", 5.0).unwrap();
    /// let choices = value.get_field_string_array("value.choices").unwrap();
    /// println!("Available choices:");
    /// for (i, choice) in choices.iter().enumerate() {
    ///     println!("  [{}] = '{}'", i, choice);
    /// }
    /// ```
    pub fn get_field_string_array(&self, field_name: &str) -> Result<Vec<String>> {
        Ok(bridge::value_get_field_string_array(
            &self.inner,
            field_name.to_string(),
        )?)
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", bridge::value_to_string(&self.inner))
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Value")
            .field("data", &bridge::value_to_string(&self.inner))
            .finish()
    }
}
