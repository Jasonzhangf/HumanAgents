//! Shared table row declaration macro for HumanAgent policy tables.
//!
//! Static rule tables are plain `&[Row]` slices consumed directly by
//! `appsdk_table_engine::{find_rule, ordered, decide, transition}`. `table_rule!`
//! only generates the row struct and its `dflt()` constructor so defaulted fields
//! are declared once instead of copied across files.

/// Declare a rule struct and generate its zero/default row constructor.
///
/// Supported defaulted field forms:
/// - `Option<T>` -> `None`
/// - `bool` -> `false`
/// - `&'static str` -> `""`
/// - `usize` -> `0`
/// - any other type with an explicit default: `field: Type = default_expr`
#[macro_export]
macro_rules! table_rule {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $($body:tt)*
        }
    ) => {
        $crate::__ha_table_rule_parse! {
            @parse [$(#[$meta])*] [$vis] [$name] [] [] [$($body)*]
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __ha_table_rule_parse {
    (@parse [$($meta:tt)*] [$vis:vis] [$name:ident] [$($decl:tt)*] [$($init:tt)*] []) => {
        $($meta)*
        $vis struct $name {
            $($decl)*
        }

        impl $name {
            #[allow(dead_code)]
            pub const fn dflt() -> Self {
                Self { $($init)* }
            }
        }
    };
    (@parse [$($meta:tt)*] [$vis:vis] [$name:ident] [$($decl:tt)*] [$($init:tt)*]
        [$(#[$fmeta:meta])* $field_vis:vis $field:ident : Option < $inner:ty > , $($rest:tt)*]) => {
        $crate::__ha_table_rule_parse! {
            @parse [$($meta)*] [$vis] [$name]
            [$($decl)* $(#[$fmeta])* $field_vis $field: Option<$inner>,]
            [$($init)* $field: None,]
            [$($rest)*]
        }
    };
    (@parse [$($meta:tt)*] [$vis:vis] [$name:ident] [$($decl:tt)*] [$($init:tt)*]
        [$(#[$fmeta:meta])* $field_vis:vis $field:ident : & 'static str , $($rest:tt)*]) => {
        $crate::__ha_table_rule_parse! {
            @parse [$($meta)*] [$vis] [$name]
            [$($decl)* $(#[$fmeta])* $field_vis $field: &'static str,]
            [$($init)* $field: "",]
            [$($rest)*]
        }
    };
    (@parse [$($meta:tt)*] [$vis:vis] [$name:ident] [$($decl:tt)*] [$($init:tt)*]
        [$(#[$fmeta:meta])* $field_vis:vis $field:ident : bool , $($rest:tt)*]) => {
        $crate::__ha_table_rule_parse! {
            @parse [$($meta)*] [$vis] [$name]
            [$($decl)* $(#[$fmeta])* $field_vis $field: bool,]
            [$($init)* $field: false,]
            [$($rest)*]
        }
    };
    (@parse [$($meta:tt)*] [$vis:vis] [$name:ident] [$($decl:tt)*] [$($init:tt)*]
        [$(#[$fmeta:meta])* $field_vis:vis $field:ident : usize , $($rest:tt)*]) => {
        $crate::__ha_table_rule_parse! {
            @parse [$($meta)*] [$vis] [$name]
            [$($decl)* $(#[$fmeta])* $field_vis $field: usize,]
            [$($init)* $field: 0,]
            [$($rest)*]
        }
    };
    (@parse [$($meta:tt)*] [$vis:vis] [$name:ident] [$($decl:tt)*] [$($init:tt)*]
        [$(#[$fmeta:meta])* $field_vis:vis $field:ident : $ty:ty = $default:expr , $($rest:tt)*]) => {
        $crate::__ha_table_rule_parse! {
            @parse [$($meta)*] [$vis] [$name]
            [$($decl)* $(#[$fmeta])* $field_vis $field: $ty,]
            [$($init)* $field: $default,]
            [$($rest)*]
        }
    };
}