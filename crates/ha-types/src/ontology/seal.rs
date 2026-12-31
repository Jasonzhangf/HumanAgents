//! Zero-cost minting seal restricting ontology proof construction to `ha-operators/src/subjects/`.

#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct SubjectMintSeal(());

#[doc(hidden)]
pub const fn __mint_seal() -> SubjectMintSeal {
    SubjectMintSeal(())
}

/// Declares a sealed proof constructor that moves every named field from the matching `*Input`.
#[macro_export]
macro_rules! sealed_mint_fn {
    ($input:ty { $($field:ident),* $(,)? }) => {
        pub fn mint(_seal: $crate::ontology::SubjectMintSeal, input: $input) -> Self {
            Self { $($field: input.$field),* }
        }
    };
}

/// Declares an `into_parts` projection that moves every named field into the parts struct.
#[macro_export]
macro_rules! sealed_into_parts_fn {
    ($parts:ident { $($field:ident),* $(,)? }) => {
        pub fn into_parts(self) -> $parts {
            $parts { $($field: self.$field),* }
        }
    };
}
