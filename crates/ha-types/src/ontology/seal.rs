//! Zero-cost minting seal restricting ontology proof construction to `ha-operators/src/subjects/`.

#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct SubjectMintSeal(());

#[doc(hidden)]
pub const fn __mint_seal() -> SubjectMintSeal {
    SubjectMintSeal(())
}
