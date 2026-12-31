//! AST-based Architecture Conformance gates (`G12`–`G15`) powered by `syn`.
//!
//! Unlike the legacy line-scanning helpers in `lib.rs`, these checks parse full Rust
//! syntax trees, ignore `#[cfg(test)]` items accurately, and fail closed on parse errors.

use std::collections::HashSet;
use proc_macro2::TokenTree;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{
    Attribute, Fields, GenericArgument, Item, ItemConst, ItemFn, ItemImpl, ItemMod,
    ItemStatic, Lit, Meta, Pat, PathArguments, Type, Visibility,
};

fn line_of<T: Spanned>(node: &T) -> usize {
    node.span().start().line
}

fn parse_ast(rel_path: &str, src: &str) -> Result<syn::File, String> {
    syn::parse_file(src).map_err(|err| {
        format!(
            "COMPILE_GATE_VIOLATION [AST_PARSE]: src/{rel_path}:{}: failed to parse Rust AST: {err}",
            err.span().start().line
        )
    })
}

fn check_parsed_ast(
    rel_path: &str,
    src: &str,
    check: impl FnOnce(&syn::File) -> Vec<String>,
) -> Vec<String> {
    match parse_ast(rel_path, src) {
        Ok(ast) => check(&ast),
        Err(err) => vec![err],
    }
}

trait ViolationVisitor: for<'ast> Visit<'ast> {
    fn into_violations(self) -> Vec<String>;
}

fn run_visitor_gate<V: ViolationVisitor>(
    rel_path: &str,
    src: &str,
    make: impl FnOnce() -> V,
) -> Vec<String> {
    check_parsed_ast(rel_path, src, |ast| {
        let mut visitor = make();
        visitor.visit_file(ast);
        visitor.into_violations()
    })
}

fn tokens_indicate_cfg_test(tokens: proc_macro2::TokenStream) -> bool {
    let mut iter = tokens.into_iter().peekable();
    while let Some(tt) = iter.next() {
        match tt {
            TokenTree::Ident(id) if id == "not" => {
                // Skip `not(...)` group so `#[cfg(not(test))]` is never treated as test-only.
                if let Some(TokenTree::Group(_)) = iter.peek() {
                    drop(iter.next());
                }
            }
            TokenTree::Ident(id) if id == "test" => return true,
            TokenTree::Group(g) => {
                if tokens_indicate_cfg_test(g.stream()) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn is_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        match &attr.meta {
            Meta::List(list) => tokens_indicate_cfg_test(list.tokens.clone()),
            _ => false,
        }
    })
}

fn has_derive_ident(attrs: &[Attribute], target: &str) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("derive") {
            return false;
        }
        let mut found = false;
        drop(attr.parse_nested_meta(|meta| {
            if meta.path.segments.last().is_some_and(|seg| seg.ident == target) {
                found = true;
            }
            Ok(())
        }));
        found
    })
}

fn has_serde_attr_flag(attrs: &[Attribute], flag: &str) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("serde") {
            return false;
        }
        match &attr.meta {
            Meta::List(list) => list.tokens.clone().into_iter().any(|tt| {
                matches!(tt, TokenTree::Ident(id) if id == flag)
            }),
            _ => false,
        }
    })
}

/// Returns true for ontology proof/stage credential structs whose construction must stay sealed
/// inside authoritative `ha-operators/src/subjects/` chips.
pub fn is_proof_struct_name(name: &str) -> bool {
    (name.starts_with("Admitted")
        || name.starts_with("Authorized")
        || name.starts_with("Validated")
        || name.starts_with("Authoritative"))
        && !name.ends_with("Input")
}

fn fields_slice(fields: &Fields) -> Vec<&syn::Field> {
    fields.iter().collect()
}

fn last_type_ident(ty: &Type) -> Option<String> {
    match ty {
        Type::Path(tp) => tp.path.segments.last().map(|s| s.ident.to_string()),
        Type::Reference(r) => last_type_ident(&r.elem),
        Type::Group(g) => last_type_ident(&g.elem),
        Type::Paren(p) => last_type_ident(&p.elem),
        _ => None,
    }
}

fn from_trait_inner_ident(seg: &syn::PathSegment) -> Option<String> {
    match &seg.arguments {
        PathArguments::AngleBracketed(ab) => ab.args.first().and_then(|arg| match arg {
            GenericArgument::Type(ty) => last_type_ident(ty),
            _ => None,
        }),
        _ => None,
    }
}

fn walk_items(items: &[Item], f: &mut impl FnMut(&Item)) {
    for item in items {
        let attrs = match item {
            Item::Struct(i) => &i.attrs,
            Item::Impl(i) => &i.attrs,
            Item::Macro(i) => &i.attrs,
            Item::Mod(i) => &i.attrs,
            _ => &[][..],
        };
        if is_cfg_test(attrs) {
            continue;
        }
        f(item);
        if let Item::Mod(m) = item {
            if let Some((_, sub_items)) = &m.content {
                walk_items(sub_items, f);
            }
        }
    }
}

/// G12: forbids sealed (all-private-field) ontology structs from deriving `Deserialize`
/// together with `#[serde(transparent)]`, which bypasses Smart Constructor validation.
pub fn check_ontology_serde_entry_bypass(
    rel_path: &str,
    src: &str,
    allowed_structs: &[&str],
) -> Vec<String> {
    let ast = match parse_ast(rel_path, src) {
        Ok(ast) => ast,
        Err(err) => return vec![err],
    };
    let mut violations = Vec::new();
    walk_items(&ast.items, &mut |item| {
        if let Item::Struct(st) = item {
            let fields = fields_slice(&st.fields);
            if fields.is_empty() {
                return;
            }
            let any_pub = fields
                .iter()
                .any(|f| matches!(f.vis, Visibility::Public(_)));
            if !any_pub
                && has_derive_ident(&st.attrs, "Deserialize")
                && has_serde_attr_flag(&st.attrs, "transparent")
            {
                let name = st.ident.to_string();
                if !allowed_structs.contains(&name.as_str()) {
                    violations.push(format!(
                        "COMPILE_GATE_VIOLATION [G12]: src/{rel_path}:{}: sealed ontology struct `{name}` combines `Deserialize` with `#[serde(transparent)]`, bypassing Smart Constructor validation; use `#[serde(try_from = \"String\")]` or a custom `Deserialize` impl.",
                        line_of(&st.ident)
                    ));
                }
            }
        }
    });
    violations
}

/// G13a: forbids public data fields on ontology proof/stage structs outside the allowlist ratchet.
pub fn check_ontology_proof_struct_fields(
    rel_path: &str,
    src: &str,
    allowed_pub_field_structs: &[&str],
) -> Vec<String> {
    let ast = match parse_ast(rel_path, src) {
        Ok(ast) => ast,
        Err(err) => return vec![err],
    };
    let mut violations = Vec::new();
    walk_items(&ast.items, &mut |item| {
        if let Item::Struct(st) = item {
            if !matches!(st.vis, Visibility::Public(_)) {
                return;
            }
            let name = st.ident.to_string();
            if !is_proof_struct_name(&name) || allowed_pub_field_structs.contains(&name.as_str()) {
                return;
            }
            let has_pub_field = fields_slice(&st.fields)
                .iter()
                .any(|f| matches!(f.vis, Visibility::Public(_)));
            if has_pub_field {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G13]: src/{rel_path}:{}: proof/stage struct `{name}` exposes public fields; seal fields private with a Smart Constructor / mint boundary.",
                    line_of(&st.ident)
                ));
            }
        }
    });
    violations
}

struct ProofLiteralVisitor<'a> {
    rel_path: &'a str,
    local_structs: HashSet<String>,
    violations: Vec<String>,
}

impl<'ast> Visit<'ast> for ProofLiteralVisitor<'_> {
    fn visit_item_mod(&mut self, i: &'ast ItemMod) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_mod(self, i);
    }
    fn visit_item_fn(&mut self, i: &'ast ItemFn) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_fn(self, i);
    }
    fn visit_item_impl(&mut self, i: &'ast ItemImpl) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_impl(self, i);
    }
    fn visit_item_const(&mut self, i: &'ast ItemConst) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_const(self, i);
    }
    fn visit_item_static(&mut self, i: &'ast ItemStatic) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_static(self, i);
    }
    fn visit_expr_struct(&mut self, expr: &'ast syn::ExprStruct) {
        if let Some(seg) = expr.path.segments.last() {
            let ident_str = seg.ident.to_string();
            let is_local =
                expr.path.segments.len() == 1 && self.local_structs.contains(&ident_str);
            if is_proof_struct_name(&ident_str) && !is_local {
                self.violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G13]: src/{}:{}: direct struct-literal construction of ontology proof `{ident_str}` is forbidden outside `ha-operators/src/subjects/`; obtain it from the authoritative Subject chip.",
                    self.rel_path,
                    line_of(&seg.ident)
                ));
            }
        }
        visit::visit_expr_struct(self, expr);
    }
}

/// G13b: forbids direct struct-literal construction of ontology proof/stage types outside
/// `ha-operators/src/subjects/`. Zero allowlist.
pub fn check_forbidden_proof_struct_literals(rel_path: &str, src: &str) -> Vec<String> {
    let ast = match parse_ast(rel_path, src) {
        Ok(ast) => ast,
        Err(err) => return vec![err],
    };
    let mut local_structs = HashSet::new();
    walk_items(&ast.items, &mut |item| {
        if let Item::Struct(st) = item {
            local_structs.insert(st.ident.to_string());
        }
    });
    let mut visitor = ProofLiteralVisitor {
        rel_path,
        local_structs,
        violations: Vec::new(),
    };
    visitor.visit_file(&ast);
    visitor.violations
}

fn is_mint_seal_ident(name: &str) -> bool {
    name == "SubjectMintSeal" || name == "__mint_seal"
}

struct MintSealVisitor<'a> {
    rel_path: &'a str,
    violations: Vec<String>,
}

impl MintSealVisitor<'_> {
    fn check_path_segments<'a>(&mut self, segments: impl Iterator<Item = &'a syn::PathSegment>) {
        for seg in segments {
            let name = seg.ident.to_string();
            if is_mint_seal_ident(&name) {
                self.violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G13c]: src/{}:{}: forbidden reference to `{name}` outside `ha-operators/src/subjects/`; only authoritative Subject chips may mint ontology proofs.",
                    self.rel_path,
                    line_of(&seg.ident)
                ));
            }
        }
    }

    fn check_import_ident(&mut self, ident: &syn::Ident, action: &str) {
        let name = ident.to_string();
        if is_mint_seal_ident(&name) {
            self.violations.push(format!(
                "COMPILE_GATE_VIOLATION [G13c]: src/{}:{}: forbidden {action} `{name}` outside `ha-operators/src/subjects/`; only authoritative Subject chips may mint ontology proofs.",
                self.rel_path,
                line_of(ident)
            ));
        }
    }
}

impl ViolationVisitor for MintSealVisitor<'_> {
    fn into_violations(self) -> Vec<String> {
        self.violations
    }
}

impl<'ast> Visit<'ast> for MintSealVisitor<'_> {
    fn visit_item_mod(&mut self, i: &'ast ItemMod) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_mod(self, i);
    }
    fn visit_item_fn(&mut self, i: &'ast ItemFn) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_fn(self, i);
    }
    fn visit_item_impl(&mut self, i: &'ast ItemImpl) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_impl(self, i);
    }
    fn visit_item_const(&mut self, i: &'ast ItemConst) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_const(self, i);
    }
    fn visit_item_static(&mut self, i: &'ast ItemStatic) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_static(self, i);
    }
    fn visit_item_struct(&mut self, i: &'ast syn::ItemStruct) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_struct(self, i);
    }
    fn visit_item_enum(&mut self, i: &'ast syn::ItemEnum) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_enum(self, i);
    }
    fn visit_item_type(&mut self, i: &'ast syn::ItemType) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_type(self, i);
    }
    fn visit_item_use(&mut self, i: &'ast syn::ItemUse) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_use(self, i);
    }
    fn visit_expr_path(&mut self, expr: &'ast syn::ExprPath) {
        self.check_path_segments(expr.path.segments.iter());
        visit::visit_expr_path(self, expr);
    }
    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        self.check_path_segments(ty.path.segments.iter());
        visit::visit_type_path(self, ty);
    }
    fn visit_use_name(&mut self, u: &'ast syn::UseName) {
        self.check_import_ident(&u.ident, "import of");
        visit::visit_use_name(self, u);
    }
    fn visit_use_rename(&mut self, u: &'ast syn::UseRename) {
        self.check_import_ident(&u.ident, "import/rename of");
        visit::visit_use_rename(self, u);
    }
}

/// G13c: forbids any reference (`ExprPath`, `TypePath`, `UseTree` name/rename) to
/// `SubjectMintSeal` or `__mint_seal` outside `ha-operators/src/subjects/`. Zero allowlist.
pub fn check_forbidden_mint_seal_usage(rel_path: &str, src: &str) -> Vec<String> {
    run_visitor_gate(rel_path, src, || MintSealVisitor {
        rel_path,
        violations: Vec::new(),
    })
}

/// G14: forbids implicit egress unwrap impls (`Deref`, `DerefMut`, `From<T> for String`,
/// or `impl_ontology_str_ref!`) on ontology types outside the one-way ratchet allowlists.
pub fn check_ontology_egress_unwrap_leakage(
    rel_path: &str,
    src: &str,
    allowed_deref_types: &[&str],
    allowed_str_ref_macro_types: &[&str],
) -> Vec<String> {
    let ast = match parse_ast(rel_path, src) {
        Ok(ast) => ast,
        Err(err) => return vec![err],
    };
    let mut violations = Vec::new();
    walk_items(&ast.items, &mut |item| match item {
        Item::Impl(imp) => {
            let Some((_, trait_path, _)) = &imp.trait_ else {
                return;
            };
            let Some(seg) = trait_path.segments.last() else {
                return;
            };
            let trait_name = seg.ident.to_string();
            if trait_name == "Deref" || trait_name == "DerefMut" {
                if let Some(ty_name) = last_type_ident(&imp.self_ty) {
                    if !allowed_deref_types.contains(&ty_name.as_str()) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G14]: src/{rel_path}:{}: implicit `{trait_name}` egress unwrap on ontology type `{ty_name}` is forbidden; expose an explicit boundary accessor instead.",
                            line_of(&seg.ident)
                        ));
                    }
                }
            } else if trait_name == "From"
                && last_type_ident(&imp.self_ty).as_deref() == Some("String")
            {
                if let Some(inner) = from_trait_inner_ident(seg) {
                    if !allowed_deref_types.contains(&inner.as_str()) {
                        violations.push(format!(
                            "COMPILE_GATE_VIOLATION [G14]: src/{rel_path}:{}: implicit `From<{inner}> for String` egress unwrap is forbidden; expose an explicit boundary accessor instead.",
                            line_of(&seg.ident)
                        ));
                    }
                }
            }
        }
        Item::Macro(mac) => {
            let is_str_ref_macro = mac
                .mac
                .path
                .segments
                .last()
                .is_some_and(|s| s.ident == "impl_ontology_str_ref");
            if !is_str_ref_macro {
                return;
            }
            if let Some(TokenTree::Ident(id)) = mac.mac.tokens.clone().into_iter().next() {
                let ty_name = id.to_string();
                if !allowed_str_ref_macro_types.contains(&ty_name.as_str()) {
                    violations.push(format!(
                        "COMPILE_GATE_VIOLATION [G14]: src/{rel_path}:{}: `impl_ontology_str_ref!({ty_name}, ...)` implicit egress unwrap is forbidden; expose an explicit boundary accessor instead.",
                        line_of(&id)
                    ));
                }
            }
        }
        _ => {}
    });
    violations
}

fn count_pat_str_lits(pat: &Pat) -> usize {
    match pat {
        Pat::Lit(lit_pat) => usize::from(matches!(&lit_pat.lit, Lit::Str(_))),
        Pat::Or(or_pat) => or_pat.cases.iter().map(count_pat_str_lits).sum(),
        Pat::TupleStruct(ts) => ts.elems.iter().map(count_pat_str_lits).sum(),
        Pat::Tuple(t) => t.elems.iter().map(count_pat_str_lits).sum(),
        Pat::Reference(r) => count_pat_str_lits(&r.pat),
        Pat::Slice(s) => s.elems.iter().map(count_pat_str_lits).sum(),
        Pat::Paren(p) => count_pat_str_lits(&p.pat),
        Pat::Struct(st) => st.fields.iter().map(|fp| count_pat_str_lits(&fp.pat)).sum(),
        Pat::Type(pt) => count_pat_str_lits(&pt.pat),
        _ => 0,
    }
}

fn pat_contains_str_lit(pat: &Pat) -> bool {
    count_pat_str_lits(pat) > 0
}

fn expr_is_str_lit(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Lit(el) => matches!(&el.lit, Lit::Str(_)),
        syn::Expr::Paren(p) => expr_is_str_lit(&p.expr),
        syn::Expr::Group(g) => expr_is_str_lit(&g.expr),
        syn::Expr::Reference(r) => expr_is_str_lit(&r.expr),
        _ => false,
    }
}

fn expr_discriminant_key(expr: &syn::Expr) -> Option<String> {
    match expr {
        syn::Expr::Path(ep) => {
            let parts: Vec<String> = ep.path.segments.iter().map(|s| s.ident.to_string()).collect();
            (!parts.is_empty()).then(|| parts.join("::"))
        }
        syn::Expr::Field(ef) => {
            let base = expr_discriminant_key(&ef.base)?;
            let member = match &ef.member {
                syn::Member::Named(id) => id.to_string(),
                syn::Member::Unnamed(idx) => idx.index.to_string(),
            };
            Some(format!("{base}.{member}"))
        }
        syn::Expr::MethodCall(mc) if mc.args.is_empty() => {
            let recv = expr_discriminant_key(&mc.receiver)?;
            Some(format!("{recv}.{}()", mc.method))
        }
        syn::Expr::Reference(er) => expr_discriminant_key(&er.expr),
        syn::Expr::Unary(eu) if matches!(eu.op, syn::UnOp::Deref(_)) => {
            expr_discriminant_key(&eu.expr).map(|inner| format!("*{inner}"))
        }
        syn::Expr::Paren(ep) => expr_discriminant_key(&ep.expr),
        syn::Expr::Group(eg) => expr_discriminant_key(&eg.expr),
        syn::Expr::Index(ei) => {
            let base = expr_discriminant_key(&ei.expr)?;
            let idx = match &*ei.index {
                syn::Expr::Lit(el) => match &el.lit {
                    Lit::Int(i) => i.base10_digits().to_string(),
                    _ => return None,
                },
                other => expr_discriminant_key(other)?,
            };
            Some(format!("{base}[{idx}]"))
        }
        _ => None,
    }
}

fn collect_str_eq_targets(cond: &syn::Expr, out: &mut Vec<String>) {
    match cond {
        syn::Expr::Binary(b) => match b.op {
            syn::BinOp::Or(_) | syn::BinOp::And(_) => {
                collect_str_eq_targets(&b.left, out);
                collect_str_eq_targets(&b.right, out);
            }
            syn::BinOp::Eq(_) => {
                if expr_is_str_lit(&b.right) {
                    if let Some(k) = expr_discriminant_key(&b.left) {
                        out.push(k);
                    }
                } else if expr_is_str_lit(&b.left) {
                    if let Some(k) = expr_discriminant_key(&b.right) {
                        out.push(k);
                    }
                }
            }
            _ => {}
        },
        syn::Expr::Paren(p) => collect_str_eq_targets(&p.expr, out),
        syn::Expr::Group(g) => collect_str_eq_targets(&g.expr, out),
        _ => {}
    }
}

fn parse_matches_macro_tokens(
    tokens: proc_macro2::TokenStream,
) -> Option<(syn::Expr, Pat, Option<syn::Expr>)> {
    use syn::parse::Parser;
    let parser = |input: syn::parse::ParseStream<'_>| -> syn::Result<(syn::Expr, Pat, Option<syn::Expr>)> {
        let scrutinee: syn::Expr = input.parse()?;
        let _comma: syn::Token![,] = input.parse()?;
        let pat = Pat::parse_multi_with_leading_vert(input)?;
        let guard = if input.peek(syn::Token![if]) {
            let _if_tok: syn::Token![if] = input.parse()?;
            Some(input.parse::<syn::Expr>()?)
        } else {
            None
        };
        let _trailing_comma: Option<syn::Token![,]> = input.parse()?;
        Ok((scrutinee, pat, guard))
    };
    parser.parse2(tokens).ok()
}

struct StringMatchVisitor<'a> {
    rel_path: &'a str,
    allowed_fn_keys: &'a [&'a str],
    current_type: Option<String>,
    current_fn: Option<String>,
    seen_else_if_spans: HashSet<(usize, usize)>,
    violations: Vec<String>,
}

impl ViolationVisitor for StringMatchVisitor<'_> {
    fn into_violations(self) -> Vec<String> {
        self.violations
    }
}

impl StringMatchVisitor<'_> {
    fn scoped_fn(
        &mut self,
        attrs: &[Attribute],
        ident: &syn::Ident,
        visit_fn: impl FnOnce(&mut Self),
    ) {
        if is_cfg_test(attrs) {
            return;
        }
        let prev = self.current_fn.take();
        self.current_fn = Some(ident.to_string());
        visit_fn(self);
        self.current_fn = prev;
    }

    fn current_fn_key(&self) -> String {
        let fn_name = self.current_fn.as_deref().unwrap_or("<toplevel>");
        match self.current_type.as_deref() {
            Some(t) => format!("{}::{t}::{fn_name}", self.rel_path),
            None => format!("{}::{fn_name}", self.rel_path),
        }
    }

    fn record_g15(&mut self, line: usize, kind_desc: &str, count: usize) {
        let key = self.current_fn_key();
        if !self.allowed_fn_keys.contains(&key.as_str()) {
            self.violations.push(format!(
                "COMPILE_GATE_VIOLATION [G15]: src/{}:{line}: handwritten string-literal {kind_desc} in `{key}` ({count} string arms) is forbidden; declare a `@table:protocols` / `@table:decisions` table evaluated via `lut::lookup_value` or `appsdk_table_engine`.",
                self.rel_path,
            ));
        }
    }
}

impl<'ast> Visit<'ast> for StringMatchVisitor<'_> {
    fn visit_item_mod(&mut self, i: &'ast ItemMod) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        visit::visit_item_mod(self, i);
    }
    fn visit_item_const(&mut self, i: &'ast ItemConst) {
        self.scoped_fn(&i.attrs, &i.ident, |this| {
            visit::visit_item_const(this, i);
        });
    }
    fn visit_item_static(&mut self, i: &'ast ItemStatic) {
        self.scoped_fn(&i.attrs, &i.ident, |this| {
            visit::visit_item_static(this, i);
        });
    }
    fn visit_item_impl(&mut self, i: &'ast ItemImpl) {
        if is_cfg_test(&i.attrs) {
            return;
        }
        let prev = self.current_type.take();
        self.current_type = last_type_ident(&i.self_ty);
        visit::visit_item_impl(self, i);
        self.current_type = prev;
    }
    fn visit_impl_item_const(&mut self, i: &'ast syn::ImplItemConst) {
        self.scoped_fn(&i.attrs, &i.ident, |this| {
            visit::visit_impl_item_const(this, i);
        });
    }
    fn visit_item_fn(&mut self, i: &'ast ItemFn) {
        self.scoped_fn(&i.attrs, &i.sig.ident, |this| {
            visit::visit_item_fn(this, i);
        });
    }
    fn visit_impl_item_fn(&mut self, i: &'ast syn::ImplItemFn) {
        self.scoped_fn(&i.attrs, &i.sig.ident, |this| {
            visit::visit_impl_item_fn(this, i);
        });
    }
    fn visit_expr_match(&mut self, expr: &'ast syn::ExprMatch) {
        let str_lit_arms = expr
            .arms
            .iter()
            .filter(|arm| pat_contains_str_lit(&arm.pat))
            .count();
        if str_lit_arms >= 2 {
            self.record_g15(line_of(&expr.match_token), "`match`", str_lit_arms);
        }
        visit::visit_expr_match(self, expr);
    }
    fn visit_expr_macro(&mut self, expr: &'ast syn::ExprMacro) {
        let is_matches = expr
            .mac
            .path
            .segments
            .last()
            .is_some_and(|s| s.ident == "matches");
        if is_matches {
            if let Some((scrutinee, pat, guard)) =
                parse_matches_macro_tokens(expr.mac.tokens.clone())
            {
                let str_lits = count_pat_str_lits(&pat);
                if str_lits >= 2 {
                    self.record_g15(line_of(&expr.mac.path), "`matches!`", str_lits);
                }
                self.visit_expr(&scrutinee);
                if let Some(g) = &guard {
                    self.visit_expr(g);
                }
                return;
            }
        }
        visit::visit_expr_macro(self, expr);
    }
    fn visit_expr_if(&mut self, expr: &'ast syn::ExprIf) {
        let start = expr.if_token.span.start();
        let loc = (start.line, start.column);
        if !self.seen_else_if_spans.contains(&loc) {
            let mut targets = Vec::new();
            let mut cur = Some(expr);
            while let Some(cif) = cur {
                collect_str_eq_targets(&cif.cond, &mut targets);
                cur = match cif.else_branch.as_ref().map(|(_, e)| &**e) {
                    Some(syn::Expr::If(next_if)) => {
                        let ns = next_if.if_token.span.start();
                        self.seen_else_if_spans.insert((ns.line, ns.column));
                        Some(next_if)
                    }
                    _ => None,
                };
            }
            let mut max_arms = 0usize;
            for (idx, key) in targets.iter().enumerate() {
                let count = targets[idx..].iter().filter(|other| *other == key).count();
                if count > max_arms {
                    max_arms = count;
                }
            }
            if max_arms >= 2 {
                self.record_g15(line_of(&expr.if_token), "`if` equality chain", max_arms);
            }
        }
        visit::visit_expr_if(self, expr);
    }
}

/// G15: forbids handwritten string-literal `match`, `matches!`, and `if` string-equality chains
/// (`>= 2` string-literal arms) outside pinned legacy function keys (`rel::Type::fn` or `rel::fn`).
pub fn check_handwritten_string_match(
    rel_path: &str,
    src: &str,
    allowed_fn_keys: &[&str],
) -> Vec<String> {
    run_visitor_gate(rel_path, src, || StringMatchVisitor {
        rel_path,
        allowed_fn_keys,
        current_type: None,
        current_fn: None,
        seen_else_if_spans: HashSet::new(),
        violations: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g12_catches_transparent_deserialize_on_sealed_struct_and_skips_try_from_and_tests() {
        let bad = r#"
            #[derive(Deserialize)]
            #[serde(transparent)]
            pub struct BadScope(String);
        "#;
        assert_eq!(check_ontology_serde_entry_bypass("ontology/a.rs", bad, &[]).len(), 1);
        assert!(check_ontology_serde_entry_bypass("ontology/a.rs", bad, &["BadScope"]).is_empty());

        let good_try_from = r#"
            #[derive(Deserialize)]
            #[serde(try_from = "String")]
            pub struct GoodScope(String);
        "#;
        assert!(check_ontology_serde_entry_bypass("ontology/a.rs", good_try_from, &[]).is_empty());

        let ignored_test = r#"
            #[cfg(test)]
            mod tests {
                #[derive(Deserialize)]
                #[serde(transparent)]
                pub struct TestOnly(String);
            }
        "#;
        assert!(check_ontology_serde_entry_bypass("ontology/a.rs", ignored_test, &[]).is_empty());
    }

    #[test]
    fn g13a_catches_pub_fields_on_proof_structs_and_allows_input_structs() {
        let bad = r#"
            pub struct AdmittedFoo {
                pub id: String,
            }
            pub struct AdmittedFooInput {
                pub id: String,
            }
            pub struct AdmittedSealed {
                id: String,
            }
        "#;
        let v = check_ontology_proof_struct_fields("ontology/s.rs", bad, &[]);
        assert_eq!(v.len(), 1);
        assert!(v[0].contains("AdmittedFoo"));
        assert!(check_ontology_proof_struct_fields("ontology/s.rs", bad, &["AdmittedFoo"]).is_empty());
    }

    #[test]
    fn g13b_catches_direct_proof_literals_and_skips_cfg_test() {
        let bad = r#"
            fn forge() -> AdmittedTaskCreate {
                let x = crate::ontology::AdmittedTaskCreate { flag: true };
                let _input = AdmittedTaskCreateInput { flag: true };
                x
            }
            #[cfg(test)]
            fn make_fixture() -> AdmittedTaskCreate {
                AdmittedTaskCreate { flag: false }
            }
            #[cfg(not(test))]
            fn prod_forge() -> AuthorizedPolicyPlan {
                AuthorizedPolicyPlan { ok: true }
            }
        "#;
        let v = check_forbidden_proof_struct_literals("foo.rs", bad);
        assert_eq!(v.len(), 2);
        assert!(v[0].contains("AdmittedTaskCreate"));
        assert!(v[1].contains("AuthorizedPolicyPlan"));
    }

    #[test]
    fn g13b_allows_file_local_proof_struct_and_rejects_external_proof_literal() {
        let src = r#"
            pub struct ValidatedLocalReq {
                pub ok: bool,
            }
            pub fn build_local() -> ValidatedLocalReq {
                ValidatedLocalReq { ok: true }
            }
            pub fn forge_external() -> AdmittedTaskCreate {
                AdmittedTaskCreate { flag: true }
            }
            #[cfg(test)]
            pub struct ValidatedTestOnly {
                pub ok: bool,
            }
            pub fn forge_test_named() -> ValidatedTestOnly {
                ValidatedTestOnly { ok: true }
            }
        "#;
        let v = check_forbidden_proof_struct_literals("local.rs", src);
        assert_eq!(v.len(), 2, "expected external + cfg(test)-named rejections, got: {v:?}");
        assert!(v[0].contains("AdmittedTaskCreate"));
        assert!(v[1].contains("ValidatedTestOnly"));
    }

    #[test]
    fn g14_catches_deref_deref_mut_from_string_and_str_ref_macro() {
        let bad = r#"
            impl Deref for NewId { type Target = str; fn deref(&self) -> &str { &self.0 } }
            impl DerefMut for NewId { fn deref_mut(&mut self) -> &mut str { &mut self.0 } }
            impl From<NewId> for String { fn from(v: NewId) -> Self { v.0 } }
            impl_ontology_str_ref!(MacroId, inner);
        "#;
        let v = check_ontology_egress_unwrap_leakage("ontology/mod.rs", bad, &[], &[]);
        assert_eq!(v.len(), 4);
        assert!(check_ontology_egress_unwrap_leakage(
            "ontology/mod.rs",
            bad,
            &["NewId"],
            &["MacroId"],
        )
        .is_empty());
    }

    #[test]
    fn g15_catches_handwritten_string_match_and_respects_allowlist_and_cfg_test() {
        let bad = r#"
            impl Demo {
                fn parse(raw: &str) -> Option<u8> {
                    match raw {
                        "a" => Some(1),
                        "b" | "c" => Some(2),
                        _ => None,
                    }
                }
            }
            fn single_arm(raw: &str) -> bool {
                match raw {
                    "only" => true,
                    _ => false,
                }
            }
            #[cfg(test)]
            fn test_match(raw: &str) -> bool {
                match raw {
                    "x" => true,
                    "y" => false,
                    _ => false,
                }
            }
        "#;
        let v = check_handwritten_string_match("demo.rs", bad, &[]);
        assert_eq!(v.len(), 1);
        assert!(v[0].contains("demo.rs::Demo::parse"));
        assert!(check_handwritten_string_match("demo.rs", bad, &["demo.rs::Demo::parse"]).is_empty());
    }

    #[test]
    fn g13b_rejects_qualified_path_even_when_local_struct_shares_name() {
        let src = r#"
            pub struct AdmittedShadow {
                pub ok: bool,
            }
            pub fn ok_local() -> AdmittedShadow {
                AdmittedShadow { ok: true }
            }
            pub fn bad_qualified() -> ha_types::AdmittedShadow {
                ha_types::AdmittedShadow { ok: false }
            }
        "#;
        let v = check_forbidden_proof_struct_literals("shadow.rs", src);
        assert_eq!(v.len(), 1, "expected qualified literal rejection, got: {v:?}");
        assert!(v[0].contains("AdmittedShadow"));
    }

    #[test]
    fn g13c_catches_mint_seal_paths_types_and_imports_and_skips_cfg_test() {
        let bad = r#"
            use ha_types::ontology::seal::{__mint_seal, SubjectMintSeal as SealAlias};
            fn forge(s: ha_types::SubjectMintSeal) -> ha_types::SubjectMintSeal {
                let _ = ha_types::__mint_seal();
                s
            }
            #[cfg(test)]
            fn test_only() {
                let _: SubjectMintSeal = __mint_seal();
            }
            #[cfg(not(test))]
            fn prod_alias() {
                let _ = __mint_seal();
            }
        "#;
        let v = check_forbidden_mint_seal_usage("evil.rs", bad);
        assert!(v.iter().all(|msg| msg.contains("[G13c]")), "unexpected: {v:?}");
        assert_eq!(v.len(), 6, "expected 2 use + 2 type + 2 expr violations, got: {v:?}");
    }

    #[test]
    fn ast_parse_error_fails_closed() {
        let broken = "pub struct Broken { unclosed";
        assert!(check_forbidden_proof_struct_literals("broken.rs", broken)[0].contains("[AST_PARSE]"));
    }

    #[test]
    fn g15_catches_matches_macro_if_chains_and_const_closures_without_false_positives() {
        let src = r#"
            const TABLE_CLOSURES: &[fn(&str) -> u8] = &[
                |s| match s {
                    "a" => 1,
                    "b" => 2,
                    _ => 0,
                }
            ];
            fn via_matches(x: &str) -> bool {
                matches!(helper("ignored1", "ignored2", x), "p0" | "p1" if x != "skip")
            }
            fn via_if_chain(x: &str) -> u8 {
                if x.trim() == "alpha" {
                    1
                } else if x.trim() == "beta" {
                    2
                } else if x.trim() == "gamma" {
                    3
                } else {
                    0
                }
            }
            fn single_or_impure_allowed(x: &str, y: &str) -> bool {
                let one_match = matches!(("lit_in_scrutinee", x), (_, "only_one"));
                let diff_vars = if x == "a" || y == "b" { true } else { false };
                let impure_call = if next_tok() == "a" || next_tok() == "b" { true } else { false };
                one_match && diff_vars && impure_call
            }
        "#;
        let v = check_handwritten_string_match("g15_ext.rs", src, &[]);
        assert_eq!(v.len(), 3, "expected 3 G15 violations, got: {v:#?}");
        assert!(v[0].contains("g15_ext.rs::TABLE_CLOSURES"));
        assert!(v[1].contains("g15_ext.rs::via_matches"));
        assert!(v[2].contains("g15_ext.rs::via_if_chain"));
    }
}
