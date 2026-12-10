//! Small helpers shared by several modules.
use serde_json::Value;

/// Python's truthiness of a JSON value (an empty array or object is false), as `edits::py_truthy_pub`.
pub(crate) fn truthy(v: Option<&Value>) -> bool {
    crate::edits::py_truthy_pub(v)
}

/// Whole seconds since the Unix epoch (0 if the clock is before it).
pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
