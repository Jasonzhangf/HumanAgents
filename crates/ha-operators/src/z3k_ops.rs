//! Shared zero-branch composition helpers for Z3K ha-operators circuit-pure files.

use pipeline_runtime::operators::mux;

pub(crate) fn when(cond: bool, f: impl FnOnce()) {
    mux::mux2_lazy(cond, (), |_| f(), |_| ());
}

pub(crate) fn on_some<T>(value: Option<T>, f: impl FnOnce(T)) {
    mux::mux_opt_lazy(value, f, || ());
}

pub(crate) fn on_ok<T, E>(value: Result<T, E>, f: impl FnOnce(T)) {
    mux::mux_result_lazy(value, f, |_| ());
}

pub(crate) fn mux_result_lazy<T, E, O>(
    value: Result<T, E>,
    ok: impl FnOnce(T) -> O,
    err: impl FnOnce(E) -> O,
) -> O {
    mux::mux_result_lazy(value, ok, err)
}

pub(crate) fn mux2_lazy<T>(cond: bool, yes: impl FnOnce() -> T, no: impl FnOnce() -> T) -> T {
    mux::mux2_lazy(cond, (), |_| yes(), |_| no())
}

pub(crate) fn mux_opt_lazy<T, O>(
    value: Option<T>,
    some: impl FnOnce(T) -> O,
    none: impl FnOnce() -> O,
) -> O {
    mux::mux_opt_lazy(value, some, none)
}

pub(crate) fn json_escape_char(ch: char) -> Option<&'static str> {
    match ch {
        '"' => Some("\\\""),
        '\\' => Some("\\\\"),
        '\n' => Some("\\n"),
        '\r' => Some("\\r"),
        '\t' => Some("\\t"),
        _ => None,
    }
}

pub(crate) fn value_into_object(
    v: serde_json::Value,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    match v {
        serde_json::Value::Object(map) => Some(map),
        _ => None,
    }
}
