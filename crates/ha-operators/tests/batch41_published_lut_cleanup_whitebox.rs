use pipeline_runtime::operators::lut::{contains_key, enabled_key, lookup_key, lookup_value};

#[test]
fn published_fail_closed_lut_operators_are_available_and_fail_closed() {
    let rows = [("a", 1u8), ("b", 2)];
    assert_eq!(contains_key(&rows, &"a"), Ok(true));
    assert_eq!(contains_key(&rows, &"missing"), Ok(false));
    assert_eq!(lookup_value(&rows, &"b"), Ok(Some(2)));
    assert_eq!(lookup_value(&rows, &"missing"), Ok(None));
    assert_eq!(lookup_key(&rows, &2u8), Ok(Some(&"b")));
    let flags = [("on", true), ("off", false)];
    assert_eq!(enabled_key(&flags, &"on"), Ok(true));
    assert_eq!(enabled_key(&flags, &"off"), Ok(false));
    assert_eq!(enabled_key(&flags, &"missing"), Ok(false));
    let duplicate = [("a", 1u8), ("a", 2)];
    assert!(contains_key(&duplicate, &"a").is_err());
    assert!(lookup_value(&duplicate, &"a").is_err());
}
