#![feature(rustc_private)]

extern crate rustc_abi;
extern crate rustc_ast;
extern crate rustc_driver;
extern crate rustc_hir;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_span;

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::process::{self, Command, ExitCode};

use rustc_abi::FieldIdx;
use rustc_ast::ast::{BindingMode, LitKind};
use rustc_driver::{Callbacks, Compilation};
use rustc_hir::def::{CtorKind, CtorOf, DefKind, Res};
use rustc_hir::def_id::{CRATE_DEF_ID, DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{self as hir, BinOpKind, Expr, ExprKind, Pat, PatExprKind, PatKind, UnOp};
use rustc_middle::middle::codegen_fn_attrs::CodegenFnAttrFlags;
use rustc_middle::ty::adjustment::{Adjust, AutoBorrow};
use rustc_middle::ty::{
    self, TyCtxt, TypeSuperVisitable, TypeVisitable, TypeVisitor, TypeckResults,
};
use rustc_span::{FileName, Pos, Span};

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let Some(rustc) = args.first() else {
        eprintln!("the dejasu driver must run as a Cargo rustc wrapper");
        return ExitCode::FAILURE;
    };
    let root = PathBuf::from(env::var_os("DEJASU_ROOT").expect("audit sets the source root"));
    let package = env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
    let facts = PathBuf::from(env::var_os("DEJASU_FACTS").expect("audit sets the facts directory"));
    // Cargo also invokes rustc to probe the toolchain. Run those probes and
    // third-party builds with the real compiler.
    let members =
        fs::read_to_string(facts.join("members")).expect("audit writes the workspace member list");
    let api_root = package.as_ref().and_then(|path| {
        members
            .lines()
            .filter_map(|member| member.split_once('\t'))
            .find_map(|(external, member)| (*path == Path::new(member)).then_some(external == "1"))
    });
    let Some(api_root) = api_root.filter(|_| args.iter().any(|arg| arg == "--crate-name")) else {
        let status = Command::new(rustc)
            .args(&args[1..])
            .status()
            .expect("run rustc");
        return ExitCode::from(
            status
                .code()
                .and_then(|code| u8::try_from(code).ok())
                .unwrap_or(1),
        );
    };

    let mut callbacks = Audit {
        root,
        facts,
        package: env::var("CARGO_PKG_NAME").expect("Cargo sets the package name"),
        api_root,
    };
    rustc_driver::catch_with_exit_code(move || rustc_driver::run_compiler(&args, &mut callbacks))
}

struct Audit {
    root: PathBuf,
    facts: PathBuf,
    package: String,
    api_root: bool,
}

impl Callbacks for Audit {
    fn after_analysis(
        &mut self,
        _: &rustc_interface::interface::Compiler,
        tcx: TyCtxt<'_>,
    ) -> Compilation {
        if let Err(error) = self.collect(tcx) {
            tcx.dcx().fatal(format!(
                "could not write fixed parameter audit facts: {error}"
            ));
        }
        Compilation::Continue
    }
}

/// Encode arbitrary source names and argument values without extra
/// dependencies in the compiler driver.
fn row(out: &mut impl io::Write, fields: &[&str]) -> io::Result<()> {
    for (index, field) in fields.iter().enumerate() {
        if index != 0 {
            out.write_all(b"\t")?;
        }
        for chunk in field.split_inclusive(['%', '\t', '\r', '\n']) {
            let escape = match chunk.as_bytes().last() {
                Some(b'%') => "%25",
                Some(b'\t') => "%09",
                Some(b'\r') => "%0D",
                Some(b'\n') => "%0A",
                _ => {
                    out.write_all(chunk.as_bytes())?;
                    continue;
                }
            };
            out.write_all(&chunk.as_bytes()[..chunk.len() - 1])?;
            out.write_all(escape.as_bytes())?;
        }
    }
    out.write_all(b"\n")
}

fn id(tcx: TyCtxt<'_>, def: DefId) -> String {
    format!("{:?}", tcx.def_path_hash(def))
}

fn function(tcx: TyCtxt<'_>, def: DefId) -> bool {
    matches!(tcx.def_kind(def), DefKind::Fn | DefKind::AssocFn)
}

fn implicit_calls(tcx: TyCtxt<'_>, def: LocalDefId) -> bool {
    let def = def.to_def_id();
    let attrs = tcx.codegen_fn_attrs(def);
    tcx.trait_of_assoc(def).is_some()
        || tcx
            .impl_of_assoc(def)
            .is_some_and(|implementation| tcx.impl_opt_trait_ref(implementation).is_some())
        || tcx.fn_sig(def).skip_binder().skip_binder().abi().as_str() != "Rust"
        || attrs.flags.intersects(
            CodegenFnAttrFlags::NO_MANGLE
                | CodegenFnAttrFlags::USED_COMPILER
                | CodegenFnAttrFlags::USED_LINKER,
        )
        || attrs.symbol_name.is_some()
}

fn location(tcx: TyCtxt<'_>, root: &Path, span: Span) -> (String, String, String) {
    let loc = tcx
        .sess
        .source_map()
        .lookup_char_pos(span.source_callsite().lo());
    let working = tcx.sess.opts.working_dir.local_path().unwrap_or(root);
    let file = match &loc.file.name {
        FileName::Real(name) => name
            .local_path()
            .map(|name| working.join(name))
            .map(|path| {
                path.strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned()
            }),
        _ => None,
    }
    .unwrap_or_else(|| loc.file.name.prefer_local_unconditionally().to_string());
    (
        file,
        loc.line.to_string(),
        (loc.col.to_usize() + 1).to_string(),
    )
}

fn binding(pattern: &Pat<'_>) -> Option<(hir::HirId, rustc_span::Ident)> {
    match pattern.kind {
        PatKind::Binding(BindingMode::NONE, local, name, None) => Some((local, name)),
        _ => None,
    }
}

struct InterfaceTypes<'a>(&'a mut Vec<DefId>);

impl<'tcx> TypeVisitor<TyCtxt<'tcx>> for InterfaceTypes<'_> {
    fn visit_ty(&mut self, value: ty::Ty<'tcx>) {
        match *value.kind() {
            ty::Adt(adt, _) => self.0.push(adt.did()),
            ty::FnDef(def, _)
            | ty::Alias(
                _,
                ty::AliasTy {
                    kind:
                        ty::Opaque { def_id: def }
                        | ty::Free { def_id: def }
                        | ty::Projection { def_id: def },
                    ..
                },
            ) => {
                self.0.push(def);
            }
            ty::Dynamic(predicates, _) => {
                if let Some(principal) = predicates.principal() {
                    self.0.push(principal.skip_binder().def_id);
                }
            }
            _ => {}
        }
        value.super_visit_with(self);
    }
}

fn exported_functions(tcx: TyCtxt<'_>, out: &mut impl io::Write) -> io::Result<()> {
    // Walk downstream-visible exports and the interfaces they expose. A
    // caller can use methods on a returned type even when it cannot name
    // that type's defining module or depend on its crate directly.
    let mut visited = HashSet::new();
    let mut items = vec![CRATE_DEF_ID.to_def_id()];
    while let Some(def) = items.pop() {
        if !visited.insert(def) {
            continue;
        }
        match tcx.def_kind(def) {
            DefKind::Mod => {
                let children = if let Some(local) = def.as_local() {
                    tcx.module_children_local(local)
                } else {
                    tcx.module_children(def)
                };
                items.extend(children.iter().filter_map(|child| {
                    if let Res::Def(_, child_def) = child.res
                        && child.vis.is_public()
                    {
                        Some(child_def)
                    } else {
                        None
                    }
                }));
            }
            DefKind::Struct | DefKind::Union | DefKind::Enum => {
                items.extend(
                    tcx.adt_def(def)
                        .all_fields()
                        .filter(|field| field.vis.is_public())
                        .map(|field| field.did),
                );
                for implementation in tcx.inherent_impls(def) {
                    items.extend(
                        tcx.associated_items(*implementation)
                            .in_definition_order()
                            .filter_map(|item| {
                                tcx.visibility(item.def_id)
                                    .is_public()
                                    .then_some(item.def_id)
                            }),
                    );
                }
            }
            DefKind::Trait => {
                items.extend(
                    tcx.associated_items(def)
                        .in_definition_order()
                        .map(|item| item.def_id),
                );
            }
            DefKind::TyAlias
            | DefKind::Field
            | DefKind::Const
            | DefKind::Static { .. }
            | DefKind::AssocConst { .. } => {
                tcx.type_of(def)
                    .instantiate_identity()
                    .visit_with(&mut InterfaceTypes(&mut items));
            }
            DefKind::OpaqueTy | DefKind::AssocTy => {
                let opaque = tcx.def_kind(def) == DefKind::OpaqueTy;
                if opaque || tcx.trait_of_assoc(def).is_some() {
                    for (clause, _) in tcx.explicit_item_bounds(def).skip_binder() {
                        clause.visit_with(&mut InterfaceTypes(&mut items));
                    }
                }
                if !opaque && tcx.defaultness(def).has_value() {
                    tcx.type_of(def)
                        .instantiate_identity()
                        .visit_with(&mut InterfaceTypes(&mut items));
                }
            }
            DefKind::Fn | DefKind::AssocFn => {
                row(out, &["external", &id(tcx, def)])?;
                tcx.fn_sig(def)
                    .instantiate_identity()
                    .visit_with(&mut InterfaceTypes(&mut items));
            }
            _ => {}
        }
    }
    Ok(())
}

impl Audit {
    fn collect(&self, tcx: TyCtxt<'_>) -> io::Result<()> {
        let mut out = BufWriter::new(File::create_new(
            self.facts.join(format!("{}.tsv", process::id())),
        )?);
        row(
            &mut out,
            &[
                "unit",
                &self.package,
                tcx.crate_name(rustc_hir::def_id::LOCAL_CRATE).as_str(),
            ],
        )?;
        if self.api_root
            && !tcx.sess.opts.test
            && tcx.crate_types().iter().any(|kind| kind.has_metadata())
        {
            exported_functions(tcx, &mut out)?;
        }
        for owner in tcx.hir_body_owners() {
            let def = owner.to_def_id();
            let body = tcx.hir_body_owned_by(owner);
            let types = tcx.typeck_body(body.id());
            let mut bound = HashMap::new();
            if function(tcx, def) {
                let caller = id(tcx, def);
                let span = tcx.def_span(def);
                let (file, line, column) = location(tcx, &self.root, span);
                let display = tcx.def_path_str(def);
                let implicit = implicit_calls(tcx, owner) || span.from_expansion();
                let mut fields = vec![
                    "def",
                    &caller,
                    &self.package,
                    &file,
                    &line,
                    &column,
                    &display,
                    if implicit { "1" } else { "0" },
                ];
                let names: Vec<_> = body
                    .params
                    .iter()
                    .enumerate()
                    .map(|(index, param)| {
                        binding(param.pat).map_or_else(String::new, |(local, name)| {
                            bound.insert(local, format!("@{caller}|{index}"));
                            name.name.to_string()
                        })
                    })
                    .collect();
                fields.extend(names.iter().map(String::as_str));
                row(&mut out, &fields)?;
            }
            let mut visitor = Calls {
                tcx,
                root: &self.root,
                types,
                bound,
                refinements: Vec::new(),
                out: &mut out,
                error: Ok(()),
            };
            visitor.visit_body(body);
            visitor.error?;
        }
        out.flush()
    }
}

struct Calls<'tcx, 'a> {
    tcx: TyCtxt<'tcx>,
    root: &'a Path,
    types: &'tcx TypeckResults<'tcx>,
    bound: HashMap<hir::HirId, String>,
    refinements: Vec<(Place, String)>,
    out: &'a mut BufWriter<File>,
    error: io::Result<()>,
}

#[derive(PartialEq, Eq)]
struct Place {
    local: hir::HirId,
    fields: Vec<FieldIdx>,
}

impl<'tcx> Calls<'tcx, '_> {
    fn callee(&self, expr: &Expr<'tcx>) -> Option<DefId> {
        let ty::FnDef(def, _) = *self.types.expr_ty(expr).kind() else {
            return None;
        };
        function(self.tcx, def).then_some(def)
    }

    fn scalar_constant(&self, def: DefId, value_type: ty::Ty<'tcx>) -> Option<String> {
        if self.tcx.generics_of(def).count() != 0 {
            return None;
        }
        if !matches!(
            value_type.kind(),
            ty::Bool | ty::Int(_) | ty::Uint(_) | ty::Char
        ) {
            return None;
        }
        let value = self.tcx.const_eval_poly(def).ok()?.try_to_scalar_int()?;
        let size = value.size();
        Some(match value_type.kind() {
            ty::Bool => value.try_to_bool().ok()?.to_string(),
            ty::Int(_) => value.to_int(size).to_string(),
            ty::Uint(_) => value.to_uint(size).to_string(),
            ty::Char => format!(
                "{:?}",
                char::from_u32(u32::try_from(value.to_uint(size)).ok()?)?
            ),
            _ => return None,
        })
    }

    fn argument(&self, expr: &Expr<'tcx>) -> String {
        let value_type = self.types.expr_ty_adjusted(expr);
        // A coercion can change the value delivered to a parameter. Byte
        // arrays are the exception here, since unsizing preserves their bytes.
        if self.types.expr_ty(expr) != value_type
            && !matches!(expr.kind, ExprKind::Lit(lit) if matches!(lit.node, LitKind::ByteStr(..)))
        {
            return String::new();
        }
        self.value(expr, value_type).unwrap_or_default()
    }

    fn value(&self, expr: &Expr<'tcx>, value_type: ty::Ty<'tcx>) -> Option<String> {
        if !self.refinements.is_empty()
            && let Some(place) = self.place(expr)
            && let Some((_, value)) = self.refinements.iter().rev().find(|(key, _)| *key == place)
        {
            return Some(value.clone());
        }
        match expr.kind {
            ExprKind::Lit(lit) => self.literal(&lit.node, false, value_type),
            ExprKind::Unary(UnOp::Neg, operand) => match operand.kind {
                ExprKind::Lit(lit) => self.literal(&lit.node, true, value_type),
                _ => None,
            },
            ExprKind::Path(ref path) => {
                self.path_value(self.types.qpath_res(path, expr.hir_id), value_type)
            }
            _ => None,
        }
    }

    fn literal(
        &self,
        literal: &LitKind,
        negated: bool,
        value_type: ty::Ty<'tcx>,
    ) -> Option<String> {
        let value = match *literal {
            LitKind::Int(value, _) if matches!(value_type.kind(), ty::Int(_) | ty::Uint(_)) => {
                let (size, signed) = value_type.int_size_and_signed(self.tcx);
                let bits = if negated {
                    value.get().wrapping_neg()
                } else {
                    value.get()
                };
                if signed {
                    size.sign_extend(bits).to_string()
                } else {
                    size.truncate(bits).to_string()
                }
            }
            _ if negated => return None,
            LitKind::Bool(value) => value.to_string(),
            LitKind::Byte(value) => value.to_string(),
            LitKind::Char(value) => format!("{value:?}"),
            LitKind::Str(value, _) => format!("{:?}", value.as_str()),
            LitKind::ByteStr(value, _) => format!("{:?}", value.as_byte_str()),
            _ => return None,
        };
        Some(format!("={value} ({value_type})"))
    }

    fn path_value(&self, path: Res, value_type: ty::Ty<'tcx>) -> Option<String> {
        match path {
            Res::Local(local) => self.bound.get(&local).cloned(),
            Res::Def(DefKind::Ctor(CtorOf::Variant, CtorKind::Const), ctor) => {
                Some(format!("={}", self.tcx.def_path_str(self.tcx.parent(ctor))))
            }
            Res::Def(DefKind::Const | DefKind::AssocConst { .. }, def) => {
                let value = self.scalar_constant(def, value_type)?;
                Some(format!("={value} ({value_type})"))
            }
            _ => None,
        }
    }

    fn place(&self, expr: &Expr<'tcx>) -> Option<Place> {
        match expr.kind {
            ExprKind::Path(ref path) => match self.types.qpath_res(path, expr.hir_id) {
                Res::Local(local) if self.bound.contains_key(&local) => Some(Place {
                    local,
                    fields: Vec::new(),
                }),
                _ => None,
            },
            // Immutable owned fields remain stable throughout the branch.
            // Reject implicit dereferences, which can reach mutable storage.
            ExprKind::Field(base, _) if self.types.expr_adjustments(base).is_empty() => {
                match self.types.expr_ty(base).kind() {
                    ty::Tuple(_) => {}
                    ty::Adt(adt, _) if adt.is_struct() => {}
                    _ => return None,
                }
                let mut place = self.place(base)?;
                place.fields.push(self.types.opt_field_index(expr.hir_id)?);
                Some(place)
            }
            _ => None,
        }
    }

    fn pattern_fact(&self, scrutinee: &Expr<'tcx>, pat: &Pat<'tcx>) -> Option<(Place, String)> {
        let PatKind::Expr(pattern) = pat.kind else {
            return None;
        };
        let value_type = self.types.expr_ty(scrutinee);
        if self.types.pat_ty(pat) != value_type
            || !self.types.expr_adjustments(scrutinee).is_empty()
        {
            return None;
        }
        let place = self.place(scrutinee)?;
        let value = match pattern.kind {
            PatExprKind::Lit { lit, negated } if primitive_equality(value_type) => {
                self.literal(&lit.node, negated, value_type)
            }
            PatExprKind::Path(ref path)
                if primitive_equality(value_type) || value_type.is_enum() =>
            {
                self.path_value(self.types.qpath_res(path, pattern.hir_id), value_type)
            }
            _ => None,
        }?;
        value.starts_with('=').then_some((place, value))
    }

    fn equality_fact(&self, left: &Expr<'tcx>, right: &Expr<'tcx>) -> Option<(Place, String)> {
        let value_type = self.types.expr_ty(left);
        if value_type != self.types.expr_ty(right)
            || !(primitive_equality(value_type)
                || value_type.is_enum() && value_type.is_structural_eq_shallow(self.tcx))
            || [left, right].iter().any(|expr| {
                self.types
                    .expr_adjustments(expr)
                    .iter()
                    .any(|adjust| !matches!(adjust.kind, Adjust::Borrow(AutoBorrow::Ref(..))))
            })
        {
            return None;
        }
        let place = self.place(left)?;
        let value = self.value(right, value_type)?;
        value.starts_with('=').then_some((place, value))
    }

    fn condition_facts(&mut self, condition: &Expr<'tcx>, truth: bool) {
        let fact = match condition.kind {
            ExprKind::DropTemps(inner) => return self.condition_facts(inner, truth),
            ExprKind::Unary(UnOp::Not, inner) => return self.condition_facts(inner, !truth),
            ExprKind::Binary(op, left, right)
                if (op.node == BinOpKind::And && truth) || (op.node == BinOpKind::Or && !truth) =>
            {
                self.condition_facts(left, truth);
                return self.condition_facts(right, truth);
            }
            ExprKind::Binary(op, left, right)
                if (op.node == BinOpKind::Eq && truth) || (op.node == BinOpKind::Ne && !truth) =>
            {
                self.equality_fact(left, right)
                    .or_else(|| self.equality_fact(right, left))
            }
            ExprKind::Let(let_expr) if truth => self.pattern_fact(let_expr.init, let_expr.pat),
            ExprKind::Match(scrutinee, arms, _) => {
                // `matches!` expands to a match returning literal booleans.
                // A unique arm returning this outcome proves its pattern.
                let mut matched = None;
                for arm in arms {
                    let ExprKind::Lit(lit) = arm.body.kind else {
                        return;
                    };
                    let LitKind::Bool(value) = lit.node else {
                        return;
                    };
                    if value == truth && matched.replace(arm.pat).is_some() {
                        return;
                    }
                }
                matched.and_then(|pat| self.pattern_fact(scrutinee, pat))
            }
            ExprKind::Path(_) | ExprKind::Field(..) if self.types.expr_ty(condition).is_bool() => {
                self.place(condition)
                    .map(|place| (place, format!("={truth} (bool)")))
            }
            _ => None,
        };
        self.refinements.extend(fact);
    }

    fn visit_guarded(&mut self, condition: &Expr<'tcx>, truth: bool, body: &'tcx Expr<'tcx>) {
        let prior = self.refinements.len();
        self.condition_facts(condition, truth);
        self.visit_expr(body);
        self.refinements.truncate(prior);
    }

    fn record_call(
        &mut self,
        callee: DefId,
        expr: &Expr<'tcx>,
        args: impl Iterator<Item = &'tcx Expr<'tcx>>,
    ) {
        let (file, line, column) = location(self.tcx, self.root, expr.span);
        let callee = id(self.tcx, callee);
        let args: Vec<_> = args.map(|arg| self.argument(arg)).collect();
        let mut fields = vec!["call", &callee, &file, &line, &column];
        fields.extend(args.iter().map(String::as_str));
        self.error = row(self.out, &fields);
    }
}

fn primitive_equality(value_type: ty::Ty<'_>) -> bool {
    matches!(
        value_type.kind(),
        ty::Bool | ty::Char | ty::Int(_) | ty::Uint(_)
    )
}

impl<'tcx> Visitor<'tcx> for Calls<'tcx, '_> {
    fn visit_local(&mut self, local: &'tcx hir::LetStmt<'tcx>) {
        intravisit::walk_local(self, local);
        if let Some((bound, _)) = binding(local.pat)
            && let Some(init) = local.init
        {
            let value = self.argument(init);
            self.bound.insert(bound, value);
        }
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if self.error.is_err() {
            return;
        }
        match expr.kind {
            ExprKind::If(condition, yes, no) => {
                self.visit_expr(condition);
                self.visit_guarded(condition, true, yes);
                if let Some(no) = no {
                    self.visit_guarded(condition, false, no);
                }
                return;
            }
            ExprKind::Binary(op, left, right)
                if matches!(op.node, BinOpKind::And | BinOpKind::Or) =>
            {
                self.visit_expr(left);
                self.visit_guarded(left, op.node == BinOpKind::And, right);
                return;
            }
            ExprKind::Match(scrutinee, arms, _) => {
                self.visit_expr(scrutinee);
                for arm in arms {
                    self.visit_pat(arm.pat);
                    let prior = self.refinements.len();
                    self.refinements
                        .extend(self.pattern_fact(scrutinee, arm.pat));
                    if let Some(guard) = arm.guard {
                        self.visit_expr(guard);
                        self.condition_facts(guard, true);
                    }
                    self.visit_expr(arm.body);
                    self.refinements.truncate(prior);
                }
                return;
            }
            ExprKind::Call(callee, args) if matches!(callee.kind, ExprKind::Path(_)) => {
                if let Some(def) = self.callee(callee) {
                    self.record_call(def, expr, args.iter());
                    for arg in args {
                        self.visit_expr(arg);
                    }
                    return;
                }
            }
            ExprKind::MethodCall(_, recv, args, _) => {
                if let Some(def) = self.types.type_dependent_def_id(expr.hir_id) {
                    self.record_call(def, expr, std::iter::once(recv).chain(args.iter()));
                }
            }
            ExprKind::Path(_) => {
                // A function used as a value can be called through a pointer
                // or generic callback that has no direct call to attribute.
                if let Some(def) = self.callee(expr) {
                    self.error = row(self.out, &["escape", &id(self.tcx, def)]);
                }
            }
            _ => {}
        }
        intravisit::walk_expr(self, expr);
    }
}
