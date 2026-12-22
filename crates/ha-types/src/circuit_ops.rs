//! Shared zero-branch composition helpers for circuit-pure files across crates.

use pipeline_runtime::operators::mux;

pub fn when(cond: bool, f: impl FnOnce()) {
    mux::mux2_lazy(cond, (), |_| f(), |_| ());
}

pub fn on_some<T>(value: Option<T>, f: impl FnOnce(T)) {
    mux::mux_opt_lazy(value, f, || ());
}

pub fn on_ok<T, E>(value: Result<T, E>, f: impl FnOnce(T)) {
    mux::mux_result_lazy(value, f, |_| ());
}

pub fn mux_result_lazy<T, E, O>(
    value: Result<T, E>,
    ok: impl FnOnce(T) -> O,
    err: impl FnOnce(E) -> O,
) -> O {
    mux::mux_result_lazy(value, ok, err)
}

pub fn mux2_lazy<T>(cond: bool, yes: impl FnOnce() -> T, no: impl FnOnce() -> T) -> T {
    mux::mux2_lazy(cond, (), |_| yes(), |_| no())
}

pub fn mux_opt_lazy<T, O>(
    value: Option<T>,
    some: impl FnOnce(T) -> O,
    none: impl FnOnce() -> O,
) -> O {
    mux::mux_opt_lazy(value, some, none)
}

const JSON_CHAR_ESCAPES: &[(char, &str)] = &[
    ('"', "\\\""),
    ('\\', "\\\\"),
    ('\n', "\\n"),
    ('\r', "\\r"),
    ('\t', "\\t"),
];

pub fn json_escape_char(ch: char) -> Option<&'static str> {
    JSON_CHAR_ESCAPES
        .iter()
        .find(|(candidate, _)| *candidate == ch)
        .map(|(_, escaped)| *escaped)
}

pub fn value_into_object(
    v: serde_json::Value,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let serde_json::Value::Object(map) = v else {
        return None;
    };
    Some(map)
}
