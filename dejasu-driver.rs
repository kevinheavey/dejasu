#![feature(rustc_private)]

extern crate rustc_abi;
extern crate rustc_ast;
extern crate rustc_data_structures;
extern crate rustc_driver;
extern crate rustc_hir;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_span;

mod dejasu_flow;

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::process::{self, Command, ExitCode};
use std::sync::{LazyLock, Mutex, OnceLock};

use rustc_abi::{FieldIdx, Size};
use rustc_ast::ast::{BindingMode, LitKind};
use rustc_data_structures::steal::Steal;
use rustc_driver::{Callbacks, Compilation};
use rustc_hir::def::{CtorKind, CtorOf, DefKind, Res};
use rustc_hir::def_id::{CRATE_DEF_ID, DefId, LocalDefId};
use rustc_hir::intravisit::{self, Visitor};
use rustc_hir::{
    self as hir, BinOpKind, Expr, ExprKind, Pat, PatExprKind, PatKind, StmtKind, UnOp,
};
use rustc_middle::middle::codegen_fn_attrs::CodegenFnAttrFlags;
use rustc_middle::ty::adjustment::{Adjust, AutoBorrow};
use rustc_middle::ty::consts::ConstExt;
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
    let package = env::var_os("CARGO_MANIFEST_DIR").and_then(|path| fs::canonicalize(path).ok());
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

type BuildMir =
    for<'tcx> fn(TyCtxt<'tcx>, LocalDefId) -> &'tcx Steal<rustc_middle::mir::Body<'tcx>>;
static BUILD_MIR: OnceLock<BuildMir> = OnceLock::new();
static FLOW_FACTS: LazyLock<Mutex<HashMap<LocalDefId, dejasu_flow::Facts>>> =
    LazyLock::new(Mutex::default);

fn collect_mir<'tcx>(
    tcx: TyCtxt<'tcx>,
    def: LocalDefId,
) -> &'tcx Steal<rustc_middle::mir::Body<'tcx>> {
    let body = BUILD_MIR
        .get()
        .expect("compiler MIR provider is registered")(tcx, def);
    if function(tcx, def.to_def_id())
        && !tcx.is_coroutine(def.to_def_id())
        && let Some(facts) = dejasu_flow::Facts::collect(tcx, &body.borrow())
    {
        FLOW_FACTS
            .lock()
            .expect("MIR facts lock")
            .insert(def, facts);
    }
    body
}

impl Callbacks for Audit {
    fn config(&mut self, config: &mut rustc_interface::interface::Config) {
        // Observe MIR when the normal compilation builds it. Querying later
        // optimization passes can run lints that Cargo check normally skips.
        config.override_queries = Some(|_, providers| {
            assert!(BUILD_MIR.set(providers.queries.mir_built).is_ok());
            providers.queries.mir_built = collect_mir;
        });
    }

    fn after_analysis(
        &mut self,
        _: &rustc_interface::interface::Compiler,
        tcx: TyCtxt<'_>,
    ) -> Compilation {
        if let Err(error) = self.collect(tcx) {
            tcx.dcx()
                .fatal(format!("could not write Dejasu audit facts: {error}"));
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

#[derive(Clone, Copy)]
enum ReturnKind {
    Option,
    Result,
}

impl ReturnKind {
    fn of(tcx: TyCtxt<'_>, ty: ty::Ty<'_>) -> Option<Self> {
        let adt = ty.ty_adt_def()?;
        let items = tcx.lang_items();
        if Some(adt.did()) == items.option_type() {
            Some(Self::Option)
        } else if tcx.is_diagnostic_item(rustc_span::sym::Result, adt.did()) {
            Some(Self::Result)
        } else {
            None
        }
    }

    fn success(self, tcx: TyCtxt<'_>) -> Option<DefId> {
        match self {
            Self::Option => tcx.lang_items().option_some_variant(),
            Self::Result => tcx.lang_items().result_ok_variant(),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Option => "Option",
            Self::Result => "Result",
        }
    }
}

fn trait_function(tcx: TyCtxt<'_>, def: DefId) -> bool {
    tcx.trait_of_assoc(def).is_some()
        || tcx
            .impl_of_assoc(def)
            .is_some_and(|implementation| tcx.impl_opt_trait_ref(implementation).is_some())
}

fn implicit_calls(tcx: TyCtxt<'_>, def: LocalDefId) -> bool {
    let def = def.to_def_id();
    let attrs = tcx.codegen_fn_attrs(def);
    trait_function(tcx, def)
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
            let flow = FLOW_FACTS.lock().expect("MIR facts lock").remove(&owner);
            let mut bound = HashMap::new();
            if function(tcx, def) {
                let caller = id(tcx, def);
                let span = tcx.def_span(def);
                let (file, line, column) = location(tcx, &self.root, span);
                let display = tcx.def_path_str(def);
                let implicit = implicit_calls(tcx, owner) || span.from_expansion();
                let const_parameters: String = body
                    .params
                    .iter()
                    .map(|param| {
                        let ty = types.pat_ty(param.pat);
                        if ty.is_integral() || ty.is_bool() || ty.is_char() {
                            '1'
                        } else {
                            '0'
                        }
                    })
                    .collect();
                let mut fields = vec![
                    "def",
                    &caller,
                    &self.package,
                    &file,
                    &line,
                    &column,
                    &display,
                    if implicit { "1" } else { "0" },
                    &const_parameters,
                    ReturnKind::of(
                        tcx,
                        tcx.fn_sig(def)
                            .instantiate_identity()
                            .skip_binder()
                            .output(),
                    )
                    .map_or("", ReturnKind::name),
                    if flow.as_ref().is_some_and(|facts| facts.success.is_some()) {
                        "1"
                    } else {
                        "0"
                    },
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
                if let Some(sources) = flow.as_ref().and_then(|facts| facts.success.as_ref()) {
                    for source in sources {
                        row(&mut out, &["return-source", &caller, &id(tcx, *source)])?;
                    }
                }
            }
            let mut visitor = Calls {
                tcx,
                root: &self.root,
                types,
                bound,
                refinements: Vec::new(),
                flow,
                pointers: LocalPointers::collect(tcx, types, body),
                owner,
                const_evaluated: matches!(
                    tcx.hir_body_const_context(owner),
                    Some(hir::ConstContext::Const { .. } | hir::ConstContext::Static(_))
                ),
                out: &mut out,
                error: Ok(()),
            };
            visitor.visit_body(body);
            visitor.error?;
            if function(tcx, def) {
                let value = visitor
                    .flow
                    .and_then(|flow| flow.returned)
                    .unwrap_or_default();
                row(&mut out, &["return", &id(tcx, def), &value])?;
            }
        }
        out.flush()
    }
}

struct Calls<'tcx, 'a> {
    tcx: TyCtxt<'tcx>,
    root: &'a Path,
    types: &'tcx TypeckResults<'tcx>,
    bound: HashMap<hir::HirId, String>,
    refinements: Vec<(Place, Refinement)>,
    flow: Option<dejasu_flow::Facts>,
    pointers: LocalPointers<'tcx>,
    owner: LocalDefId,
    const_evaluated: bool,
    out: &'a mut BufWriter<File>,
    error: io::Result<()>,
}

#[derive(PartialEq, Eq)]
struct Place {
    local: hir::HirId,
    fields: Vec<FieldIdx>,
}

enum Refinement {
    Exact(String),
    Bounds(Integer, Integer),
}

#[derive(Default)]
struct LocalPointers<'tcx> {
    targets: HashMap<hir::HirId, (DefId, ty::GenericArgsRef<'tcx>, hir::HirId)>,
    initializers: HashSet<hir::HirId>,
}

impl<'tcx> LocalPointers<'tcx> {
    fn collect(
        tcx: TyCtxt<'tcx>,
        types: &'tcx TypeckResults<'tcx>,
        body: &'tcx hir::Body<'tcx>,
    ) -> Self {
        let mut scan = PointerUses {
            tcx,
            types,
            local: Self::default(),
            escapes: HashSet::new(),
            closures: false,
        };
        scan.visit_body(body);
        if scan.closures {
            return Self::default();
        }
        scan.local
            .targets
            .retain(|local, _| !scan.escapes.contains(local));
        scan.local
            .initializers
            .extend(scan.local.targets.values().map(|(_, _, init)| *init));
        scan.local
    }
}

struct PointerUses<'tcx> {
    tcx: TyCtxt<'tcx>,
    types: &'tcx TypeckResults<'tcx>,
    local: LocalPointers<'tcx>,
    escapes: HashSet<hir::HirId>,
    closures: bool,
}

impl<'tcx> Visitor<'tcx> for PointerUses<'tcx> {
    fn visit_local(&mut self, local: &'tcx hir::LetStmt<'tcx>) {
        intravisit::walk_local(self, local);
        if let Some((id, _)) = binding(local.pat)
            && let Some(init) = local.init
            && matches!(init.kind, ExprKind::Path(_))
            && let ty::FnDef(def, args) = *self.types.expr_ty(init).kind()
            && function(self.tcx, def)
        {
            self.local
                .targets
                .insert(id, (def, args.skip_binder(), init.hir_id));
        }
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        match expr.kind {
            ExprKind::Closure(_) => self.closures = true,
            ExprKind::Call(callee, args) if matches!(callee.kind, ExprKind::Path(ref path) if matches!(self.types.qpath_res(path, callee.hir_id), Res::Local(_))) =>
            {
                for arg in args {
                    self.visit_expr(arg);
                }
                return;
            }
            ExprKind::Path(ref path)
                if let Res::Local(id) = self.types.qpath_res(path, expr.hir_id) =>
            {
                self.escapes.insert(id);
            }
            _ => {}
        }
        intravisit::walk_expr(self, expr);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Integer {
    Signed(i128),
    Unsigned(u128),
}

impl Integer {
    fn from_bits(bits: u128, size: Size, signed: bool) -> Self {
        if signed {
            Self::Signed(size.sign_extend(bits))
        } else {
            Self::Unsigned(size.truncate(bits))
        }
    }

    fn as_bits(self) -> u128 {
        match self {
            Self::Signed(value) => value as u128,
            Self::Unsigned(value) => value,
        }
    }

    fn argument(self, value_type: ty::Ty<'_>) -> String {
        match self {
            Self::Signed(value) => format!("={value} ({value_type})"),
            Self::Unsigned(value) => format!("={value} ({value_type})"),
        }
    }

    fn limits(size: Size, signed: bool) -> (Self, Self) {
        if signed {
            (
                Self::Signed(size.signed_int_min()),
                Self::Signed(size.signed_int_max()),
            )
        } else {
            (Self::Unsigned(0), Self::Unsigned(size.unsigned_int_max()))
        }
    }

    fn binary(self, op: BinOpKind, right: Self, size: Size) -> Option<Self> {
        if matches!(op, BinOpKind::Shl | BinOpKind::Shr) {
            let shift = u32::try_from(right.as_bits()).ok()?;
            if u64::from(shift) >= size.bits() {
                return None;
            }
            let bits = match (op, self) {
                (BinOpKind::Shl, value) => value.as_bits() << shift,
                (_, Self::Signed(value)) => (value >> shift) as u128,
                (_, Self::Unsigned(value)) => value >> shift,
            };
            return Some(Self::from_bits(bits, size, matches!(self, Self::Signed(_))));
        }
        macro_rules! calculate {
            ($left:ident, $right:ident) => {
                match op {
                    BinOpKind::Add => $left.checked_add($right),
                    BinOpKind::Sub => $left.checked_sub($right),
                    BinOpKind::Mul => $left.checked_mul($right),
                    BinOpKind::Div => $left.checked_div($right),
                    BinOpKind::Rem => $left.checked_rem($right),
                    BinOpKind::BitXor => Some($left ^ $right),
                    BinOpKind::BitAnd => Some($left & $right),
                    BinOpKind::BitOr => Some($left | $right),
                    _ => None,
                }
            };
        }
        let (value, signed) = match (self, right) {
            (Self::Signed(left), Self::Signed(right)) => {
                // Both division and remainder panic for MIN / -1 at the
                // operand width, even if the calculation fits in i128.
                if matches!(op, BinOpKind::Div | BinOpKind::Rem)
                    && left == size.signed_int_min()
                    && right == -1
                {
                    return None;
                }
                (Self::Signed(calculate!(left, right)?), true)
            }
            (Self::Unsigned(left), Self::Unsigned(right)) => {
                (Self::Unsigned(calculate!(left, right)?), false)
            }
            _ => return None,
        };
        let (min, max) = Self::limits(size, signed);
        (min <= value && value <= max).then_some(value)
    }
}

impl<'tcx> Calls<'tcx, '_> {
    fn callee(&self, expr: &Expr<'tcx>) -> Option<DefId> {
        let ty::FnDef(def, _) = *self.types.expr_ty(expr).kind() else {
            return None;
        };
        function(self.tcx, def).then_some(def)
    }

    fn unwrap_input(&self, expr: &'tcx Expr<'tcx>) -> Option<&'tcx Expr<'tcx>> {
        let (method, input) = match expr.kind {
            ExprKind::MethodCall(_, input, _, _) => {
                (self.types.type_dependent_def_id(expr.hir_id)?, input)
            }
            ExprKind::Call(method, args) => (self.callee(method)?, args.first()?),
            ExprKind::DropTemps(inner) | ExprKind::Ret(Some(inner)) => {
                return self.unwrap_input(inner);
            }
            _ => return None,
        };
        if !matches!(self.tcx.item_name(method).as_str(), "unwrap" | "expect")
            || trait_function(self.tcx, method)
        {
            return None;
        }
        let implementation = self.tcx.impl_of_assoc(method)?;
        let self_ty = self
            .tcx
            .type_of(implementation)
            .instantiate_identity()
            .skip_norm_wip();
        ReturnKind::of(self.tcx, self_ty).map(|_| input)
    }

    fn unwrap_after_let(&self, local: &hir::LetStmt<'tcx>) -> bool {
        let Some((bound, _)) = binding(local.pat) else {
            return false;
        };
        let hir::Node::Stmt(statement) = self.tcx.parent_hir_node(local.hir_id) else {
            return false;
        };
        let hir::Node::Block(block) = self.tcx.parent_hir_node(statement.hir_id) else {
            return false;
        };
        let Some(index) = block
            .stmts
            .iter()
            .position(|stmt| stmt.hir_id == statement.hir_id)
        else {
            return false;
        };
        // The next expression executes unconditionally after the initializer.
        let next = match block.stmts.get(index + 1).map(|stmt| stmt.kind) {
            Some(StmtKind::Expr(expr) | StmtKind::Semi(expr)) => Some(expr),
            Some(StmtKind::Let(local)) => local.init,
            Some(StmtKind::Item(_)) => None,
            None => block.expr,
        };
        next.and_then(|expr| self.unwrap_input(expr))
            .is_some_and(|input| {
                matches!(input.kind, ExprKind::Path(ref path)
                if self.types.qpath_res(path, input.hir_id) == Res::Local(bound))
            })
    }

    fn always_unwrapped(&self, expr: &Expr<'tcx>) -> bool {
        if ReturnKind::of(self.tcx, self.types.expr_ty(expr)).is_none() {
            return false;
        }
        let mut child = expr.hir_id;
        for (parent, node) in self.tcx.hir_parent_iter(child) {
            match node {
                hir::Node::Block(block) if block.expr.is_some_and(|tail| tail.hir_id == child) => {}
                hir::Node::Expr(outer) => match outer.kind {
                    ExprKind::Block(block, _) if block.hir_id == child => {}
                    ExprKind::DropTemps(inner) if inner.hir_id == child => {}
                    _ => {
                        return self
                            .unwrap_input(outer)
                            .is_some_and(|input| input.hir_id == child);
                    }
                },
                hir::Node::LetStmt(local)
                    if local.init.is_some_and(|init| init.hir_id == child) =>
                {
                    return self.unwrap_after_let(local);
                }
                _ => return false,
            }
            child = parent;
        }
        false
    }

    fn scalar_constant(&self, def: DefId, value_type: ty::Ty<'tcx>) -> Option<String> {
        if self.tcx.generics_of(def).count() != 0 {
            return None;
        }
        if !matches!(
            value_type.kind(),
            ty::Bool | ty::Int(_) | ty::Uint(_) | ty::Char | ty::Float(_)
        ) {
            return None;
        }
        let value = self.tcx.const_eval_poly(def).ok()?.try_to_scalar_int()?;
        let size = value.size();
        let value = match value_type.kind() {
            ty::Bool => value.try_to_bool().ok()?.to_string(),
            ty::Int(_) => value.to_int(size).to_string(),
            ty::Uint(_) => value.to_uint(size).to_string(),
            ty::Char => format!(
                "{:?}",
                char::from_u32(u32::try_from(value.to_uint(size)).ok()?)?
            ),
            ty::Float(_) => {
                let bits = value.to_bits(size);
                return Some(format!("={value_type}::from_bits({bits:#x})"));
            }
            _ => return None,
        };
        Some(format!("={value} ({value_type})"))
    }

    fn argument(&mut self, expr: &'tcx Expr<'tcx>) -> String {
        self.adjusted_value(expr).unwrap_or_default()
    }

    fn adjusted_value(&mut self, expr: &'tcx Expr<'tcx>) -> Option<String> {
        let value_type = self.types.expr_ty_adjusted(expr);
        // A coercion can change the value delivered to a parameter. Byte
        // arrays are the exception here, since unsizing preserves their bytes.
        if self.types.expr_ty(expr) != value_type
            && !matches!(expr.kind, ExprKind::Lit(lit) if matches!(lit.node, LitKind::ByteStr(..)))
        {
            return None;
        }
        self.value(expr, value_type)
    }

    fn value(&mut self, expr: &'tcx Expr<'tcx>, value_type: ty::Ty<'tcx>) -> Option<String> {
        if !self.refinements.is_empty()
            && let Some(place) = self.place(expr)
            && let Some(value) = self.refined_value(&place, value_type)
        {
            return Some(value);
        }
        match expr.kind {
            ExprKind::Lit(lit) => self.literal(&lit.node, false, value_type),
            ExprKind::Unary(UnOp::Neg, operand) => match operand.kind {
                ExprKind::Lit(lit) => self.literal(&lit.node, true, value_type),
                _ if matches!(value_type.kind(), ty::Int(_)) => {
                    let operand = self.integer(operand)?;
                    let size = value_type.primitive_size(self.tcx);
                    Some(
                        Integer::Signed(0)
                            .binary(BinOpKind::Sub, operand, size)?
                            .argument(value_type),
                    )
                }
                _ => None,
            },
            ExprKind::Unary(UnOp::Not, operand) if value_type.is_bool() => self
                .boolean(operand)
                .map(|value| format!("={} (bool)", !value)),
            ExprKind::Unary(UnOp::Not, operand) if value_type.is_integral() => {
                let (size, signed) = value_type.int_size_and_signed(self.tcx);
                let value = self.integer(operand)?;
                Some(Integer::from_bits(!value.as_bits(), size, signed).argument(value_type))
            }
            ExprKind::Binary(op, left, right) if value_type.is_integral() => {
                self.integer_expression(op.node, left, right, value_type)
            }
            ExprKind::Cast(operand, _) if value_type.is_integral() => {
                let (size, signed) = value_type.int_size_and_signed(self.tcx);
                let value = self.integer(operand)?;
                Some(Integer::from_bits(value.as_bits(), size, signed).argument(value_type))
            }
            ExprKind::DropTemps(inner) => self.adjusted_value(inner),
            ExprKind::Block(block, _) if !block.targeted_by_break => {
                let tail = block.expr?;
                let prior = self.refinements.len();
                for stmt in block.stmts {
                    self.after_statement(stmt);
                }
                let result = self.adjusted_value(tail);
                self.refinements.truncate(prior);
                result
            }
            ExprKind::If(condition, yes, Some(no)) => self.if_value(condition, yes, no),
            ExprKind::Match(scrutinee, arms, _) => self.match_value(scrutinee, arms),
            ExprKind::ConstBlock(constant) => {
                let owner = constant.def_id;
                let body = self.tcx.hir_body_owned_by(owner);
                let mut nested = Calls {
                    tcx: self.tcx,
                    root: self.root,
                    types: self.tcx.typeck_body(body.id()),
                    bound: HashMap::new(),
                    refinements: Vec::new(),
                    flow: None,
                    pointers: LocalPointers::default(),
                    owner,
                    const_evaluated: true,
                    out: self.out,
                    error: Ok(()),
                };
                nested.adjusted_value(body.value)
            }
            ExprKind::Call(callee, _) => {
                let ty::FnDef(def, args) = *self.types.expr_ty(callee).kind() else {
                    return None;
                };
                let size_of = self
                    .tcx
                    .intrinsic(def)
                    .is_some_and(|intrinsic| intrinsic.name.as_str() == "size_of")
                    || (self.tcx.crate_name(def.krate).as_str() == "core"
                        && self.tcx.item_name(def).as_str() == "size_of"
                        && self.tcx.item_name(self.tcx.parent(def)).as_str() == "mem");
                if size_of
                    && let Some(arg) = args.skip_binder().get(0).and_then(|arg| arg.as_type())
                    && let Ok(layout) = self.tcx.layout_of(
                        ty::TypingEnv::post_analysis(self.tcx, self.owner).as_query_input(arg),
                    )
                {
                    return Some(format!("={} ({value_type})", layout.size.bytes()));
                }
                self.return_expression(def)
            }
            ExprKind::MethodCall(_, receiver, _, _) => {
                let def = self.types.type_dependent_def_id(expr.hir_id)?;
                if self.tcx.lang_items().slice_len_fn() == Some(def)
                    && let ty::Array(_, length) = self.types.expr_ty(receiver).peel_refs().kind()
                    && let Some(length) = length.try_to_target_usize(self.tcx)
                {
                    return Some(format!("={length} ({value_type})"));
                }
                self.return_expression(def)
            }
            ExprKind::Path(ref path) => {
                self.path_value(self.types.qpath_res(path, expr.hir_id), value_type)
            }
            _ => None,
        }
    }

    fn return_expression(&self, def: DefId) -> Option<String> {
        (function(self.tcx, def) && !trait_function(self.tcx, def))
            .then(|| format!("${}", id(self.tcx, def)))
    }

    fn integer_expression(
        &mut self,
        op: BinOpKind,
        left: &'tcx Expr<'tcx>,
        right: &'tcx Expr<'tcx>,
        ty: ty::Ty<'tcx>,
    ) -> Option<String> {
        if ![left, right].iter().all(|expr| {
            let ty = self.types.expr_ty(expr);
            ty.is_integral() && ty == self.types.expr_ty_adjusted(expr)
        }) {
            return None;
        }
        let (size, signed) = ty.int_size_and_signed(self.tcx);
        let left_value = self.adjusted_value(left)?;
        let right_value = self.adjusted_value(right)?;
        if let (Some(left), Some(right)) = (parse_integer(&left_value), parse_integer(&right_value))
        {
            return Some(left.binary(op, right, size)?.argument(ty));
        }
        let operator = match op {
            BinOpKind::Add => "+",
            BinOpKind::Sub => "-",
            BinOpKind::Mul => "*",
            BinOpKind::Div => "/",
            BinOpKind::Rem => "%",
            BinOpKind::Shl => "<<",
            BinOpKind::Shr => ">>",
            BinOpKind::BitAnd => "&",
            BinOpKind::BitOr => "|",
            BinOpKind::BitXor => "^",
            _ => return None,
        };
        if left_value.is_empty() || right_value.is_empty() {
            return None;
        }
        Some(format!(
            "#{operator},{},{},{ty},{}:{left_value}{right_value}",
            size.bits(),
            u8::from(signed),
            left_value.len()
        ))
    }

    fn integer(&mut self, expr: &'tcx Expr<'tcx>) -> Option<Integer> {
        let value_type = self.types.expr_ty(expr);
        if !value_type.is_integral() || self.types.expr_ty_adjusted(expr) != value_type {
            return None;
        }
        let value = self.value(expr, value_type)?;
        let (number, _) = value.strip_prefix('=')?.split_once(' ')?;
        match value_type.kind() {
            ty::Int(_) => number.parse().ok().map(Integer::Signed),
            ty::Uint(_) => number.parse().ok().map(Integer::Unsigned),
            _ => None,
        }
    }

    fn boolean(&mut self, expr: &'tcx Expr<'tcx>) -> Option<bool> {
        if !self.types.expr_ty(expr).is_bool() {
            return None;
        }
        match self.adjusted_value(expr)?.as_str() {
            "=true (bool)" => Some(true),
            "=false (bool)" => Some(false),
            _ => None,
        }
    }

    fn if_value(
        &mut self,
        condition: &'tcx Expr<'tcx>,
        yes: &'tcx Expr<'tcx>,
        no: &'tcx Expr<'tcx>,
    ) -> Option<String> {
        let outcome = self.boolean(condition);
        let mut agreeing = None;
        for (truth, branch) in [(true, yes), (false, no)] {
            if outcome.is_some_and(|value| value != truth) || self.types.expr_ty(branch).is_never()
            {
                continue;
            }
            let value =
                self.with_condition(condition, truth, |this| this.adjusted_value(branch))?;
            if agreeing
                .as_ref()
                .is_some_and(|value_so_far| *value_so_far != value)
            {
                return None;
            }
            agreeing = Some(value);
        }
        agreeing
    }

    fn match_value(
        &mut self,
        scrutinee: &'tcx Expr<'tcx>,
        arms: &'tcx [hir::Arm<'tcx>],
    ) -> Option<String> {
        let mut agreeing = None;
        for arm in arms {
            if self.types.expr_ty(arm.body).is_never() {
                continue;
            }
            let prior = self.refinements.len();
            self.refinements
                .extend(self.pattern_fact(scrutinee, arm.pat));
            if let Some(guard) = arm.guard {
                self.condition_facts(guard, true);
            }
            let value = self.adjusted_value(arm.body);
            self.refinements.truncate(prior);
            let value = value?;
            if agreeing
                .as_ref()
                .is_some_and(|value_so_far| *value_so_far != value)
            {
                return None;
            }
            agreeing = Some(value);
        }
        agreeing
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
            Res::Def(DefKind::ConstParam, def) => {
                let index = self
                    .tcx
                    .generics_of(self.owner)
                    .param_def_id_to_index(self.tcx, def)?;
                Some(format!("&{}|{index}", id(self.tcx, self.owner.to_def_id())))
            }
            Res::Def(DefKind::Ctor(CtorOf::Variant, CtorKind::Const), ctor) => {
                Some(format!("={}", self.tcx.def_path_str(self.tcx.parent(ctor))))
            }
            Res::Def(DefKind::Const | DefKind::AssocConst { .. }, def) => {
                self.scalar_constant(def, value_type)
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

    fn refined_value(&self, place: &Place, value_type: ty::Ty<'tcx>) -> Option<String> {
        let mut bounds: Option<(Integer, Integer)> = None;
        for (key, refinement) in self.refinements.iter().rev() {
            if key != place {
                continue;
            }
            match refinement {
                Refinement::Exact(value) => return Some(value.clone()),
                Refinement::Bounds(min, max) => {
                    bounds = Some(
                        bounds.map_or((*min, *max), |(low, high)| (low.max(*min), high.min(*max))),
                    );
                }
            }
        }
        let (min, max) = bounds?;
        (min == max).then(|| min.argument(value_type))
    }

    fn pattern_fact(&self, scrutinee: &Expr<'tcx>, pat: &Pat<'tcx>) -> Option<(Place, Refinement)> {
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
        value
            .starts_with('=')
            .then_some((place, Refinement::Exact(value)))
    }

    fn equality_fact(
        &mut self,
        left: &'tcx Expr<'tcx>,
        right: &'tcx Expr<'tcx>,
    ) -> Option<(Place, Refinement)> {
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
        value
            .starts_with('=')
            .then_some((place, Refinement::Exact(value)))
    }

    fn bound_fact(
        &mut self,
        place: &'tcx Expr<'tcx>,
        op: BinOpKind,
        limit: &'tcx Expr<'tcx>,
    ) -> Option<(Place, Refinement)> {
        let value_type = self.types.expr_ty(place);
        if !value_type.is_integral()
            || value_type != self.types.expr_ty(limit)
            || value_type != self.types.expr_ty_adjusted(place)
        {
            return None;
        }
        let place = self.place(place)?;
        let limit = self.integer(limit)?;
        let (size, signed) = value_type.int_size_and_signed(self.tcx);
        let (min, max) = Integer::limits(size, signed);
        let one = Integer::from_bits(1, size, signed);
        let (low, high) = match op {
            BinOpKind::Lt => (min, limit.binary(BinOpKind::Sub, one, size)?),
            BinOpKind::Le => (min, limit),
            BinOpKind::Gt => (limit.binary(BinOpKind::Add, one, size)?, max),
            BinOpKind::Ge => (limit, max),
            _ => return None,
        };
        Some((place, Refinement::Bounds(low, high)))
    }

    fn condition_facts(&mut self, condition: &'tcx Expr<'tcx>, truth: bool) {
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
            ExprKind::Binary(op, left, right) => {
                use BinOpKind::{Ge, Gt, Le, Lt};
                let (direct, reversed) = match (op.node, truth) {
                    (Lt, true) | (Ge, false) => (Lt, Gt),
                    (Le, true) | (Gt, false) => (Le, Ge),
                    (Gt, true) | (Le, false) => (Gt, Lt),
                    (Ge, true) | (Lt, false) => (Ge, Le),
                    _ => return,
                };
                self.bound_fact(left, direct, right)
                    .or_else(|| self.bound_fact(right, reversed, left))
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
                    .map(|place| (place, Refinement::Exact(format!("={truth} (bool)"))))
            }
            _ => None,
        };
        self.refinements.extend(fact);
    }

    fn with_condition<T>(
        &mut self,
        condition: &'tcx Expr<'tcx>,
        truth: bool,
        visit: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let prior = self.refinements.len();
        self.condition_facts(condition, truth);
        let result = visit(self);
        self.refinements.truncate(prior);
        result
    }

    fn after_statement(&mut self, stmt: &'tcx hir::Stmt<'tcx>) {
        let expr = match stmt.kind {
            StmtKind::Expr(expr) | StmtKind::Semi(expr) => expr,
            StmtKind::Let(local) if let Some(init) = local.init => {
                if local.els.is_some() {
                    // A let-else must diverge on mismatch, so a subsequent
                    // statement can only see a successful match.
                    self.refinements.extend(self.pattern_fact(init, local.pat));
                }
                init
            }
            _ => return,
        };
        let mut expr = expr;
        while let ExprKind::DropTemps(inner) = expr.kind {
            expr = inner;
        }
        if let ExprKind::If(condition, yes, no) = expr.kind {
            if self.types.expr_ty(yes).is_never() {
                self.condition_facts(condition, false);
            } else if no.is_some_and(|no| self.types.expr_ty(no).is_never()) {
                self.condition_facts(condition, true);
            }
        }
    }

    fn record_call(
        &mut self,
        callee: DefId,
        expr: &Expr<'tcx>,
        args: impl Iterator<Item = &'tcx Expr<'tcx>>,
    ) {
        if self.error.is_err() {
            return;
        }
        let (file, line, column) = location(self.tcx, self.root, expr.span);
        let mut args: Vec<_> = args.map(|arg| self.argument(arg)).collect();
        if let Some(known) = self
            .flow
            .as_ref()
            .and_then(|flow| flow.calls.get(&(callee, expr.span)))
            && args.len() == known.len()
        {
            for (arg, proof) in args.iter_mut().zip(known) {
                if !arg.starts_with('=')
                    && let Some(proof) = proof
                {
                    arg.clone_from(proof);
                }
            }
        }
        let callee = id(self.tcx, callee);
        let mut fields = vec![
            "call",
            &callee,
            &file,
            &line,
            &column,
            if self.const_evaluated { "1" } else { "0" },
            if self.always_unwrapped(expr) {
                "1"
            } else {
                "0"
            },
        ];
        fields.extend(args.iter().map(String::as_str));
        self.error = row(self.out, &fields);
    }

    fn record_generics(&mut self, callee: DefId, args: ty::GenericArgsRef<'tcx>) {
        for (index, arg) in args.iter().enumerate() {
            let Some(constant) = arg.as_const() else {
                continue;
            };
            let value = match constant.kind() {
                ty::ConstKind::Value(value) if value.ty.is_integral() => {
                    let (size, signed) = value.ty.int_size_and_signed(self.tcx);
                    rustc_middle::mir::Const::Ty(value.ty, constant)
                        .try_to_bits(size)
                        .map(|bits| Integer::from_bits(bits, size, signed).argument(value.ty))
                }
                _ => None,
            }
            .unwrap_or_default();
            if self.error.is_err() {
                return;
            }
            self.error = row(
                self.out,
                &["generic", &id(self.tcx, callee), &index.to_string(), &value],
            );
        }
    }
}

fn parse_integer(value: &str) -> Option<Integer> {
    let (number, ty) = value.strip_prefix('=')?.split_once(" (")?;
    match ty.as_bytes().first()? {
        b'i' => number.parse().ok().map(Integer::Signed),
        b'u' => number.parse().ok().map(Integer::Unsigned),
        _ => None,
    }
}

fn primitive_equality(value_type: ty::Ty<'_>) -> bool {
    matches!(
        value_type.kind(),
        ty::Bool | ty::Char | ty::Int(_) | ty::Uint(_)
    )
}

impl<'tcx> Visitor<'tcx> for Calls<'tcx, '_> {
    fn visit_block(&mut self, block: &'tcx hir::Block<'tcx>) {
        let prior = self.refinements.len();
        self.visit_id(block.hir_id);
        for stmt in block.stmts {
            self.visit_stmt(stmt);
            self.after_statement(stmt);
        }
        if let Some(tail) = block.expr {
            self.visit_expr(tail);
        }
        self.refinements.truncate(prior);
    }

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
                self.with_condition(condition, true, |this| this.visit_expr(yes));
                if let Some(no) = no {
                    self.with_condition(condition, false, |this| this.visit_expr(no));
                }
                return;
            }
            ExprKind::Binary(op, left, right)
                if matches!(op.node, BinOpKind::And | BinOpKind::Or) =>
            {
                self.visit_expr(left);
                self.with_condition(left, op.node == BinOpKind::And, |this| {
                    this.visit_expr(right)
                });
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
                let resolved = match callee.kind {
                    ExprKind::Path(ref path)
                        if let Res::Local(local) = self.types.qpath_res(path, callee.hir_id) =>
                    {
                        self.pointers
                            .targets
                            .get(&local)
                            .map(|(def, args, _)| (*def, *args))
                    }
                    _ => None,
                }
                .or_else(|| {
                    let ty::FnDef(_, generic_args) = *self.types.expr_ty(callee).kind() else {
                        return None;
                    };
                    Some((self.callee(callee)?, generic_args.skip_binder()))
                });
                if let Some((def, generics)) = resolved {
                    for arg in args {
                        self.visit_expr(arg);
                    }
                    self.record_call(def, expr, args.iter());
                    self.record_generics(def, generics);
                    return;
                }
            }
            ExprKind::MethodCall(_, recv, args, _) => {
                if let Some(def) = self.types.type_dependent_def_id(expr.hir_id) {
                    intravisit::walk_expr(self, expr);
                    self.record_call(def, expr, std::iter::once(recv).chain(args.iter()));
                    self.record_generics(def, self.types.node_args(expr.hir_id));
                    return;
                }
            }
            ExprKind::Path(_) => {
                // A function used as a value can be called through a pointer
                // or generic callback that has no direct call to attribute.
                if !self.pointers.initializers.contains(&expr.hir_id)
                    && let Some(def) = self.callee(expr)
                {
                    self.error = row(self.out, &["escape", &id(self.tcx, def)]);
                }
            }
            _ => {}
        }
        intravisit::walk_expr(self, expr);
    }
}
