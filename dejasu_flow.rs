//! Value facts from the compiler's runtime MIR before inlining.
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use rustc_abi::VariantIdx;
use rustc_hir::BinOpKind;
use rustc_hir::def_id::DefId;
use rustc_middle::mir::{
    self, AggregateKind, BinOp, Body, BorrowKind, CastKind, Local, Operand, Place, PlaceElem,
    Rvalue, StatementKind, TerminatorKind, UnOp,
};
use rustc_middle::ty::consts::ConstExt;
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::Span;

use super::{Integer, ReturnKind, function, trait_function};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Value<'tcx> {
    Unknown,
    Bits(u128),
    Symbol(Local),
    Reference(Rc<Self>),
    Fields(Option<VariantIdx>, Rc<Vec<Self>>),
    Function(DefId),
    ReturnSource(DefId),
    Discriminant(Rc<Self>, Ty<'tcx>),
    Binary(BinOp, Ty<'tcx>, Rc<(Self, Self)>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Constraint<'tcx> {
    value: Option<Value<'tcx>>,
    return_source: Option<DefId>,
    min: Option<Integer>,
    max: Option<Integer>,
    mask: u128,
    bits: u128,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct State<'tcx> {
    locals: Vec<Value<'tcx>>,
    constraints: Vec<Constraint<'tcx>>,
}

#[derive(Default)]
pub(super) struct Facts {
    pub(super) calls: HashMap<(DefId, Span), Vec<Option<String>>>,
    pub(super) returned: Option<String>,
    pub(super) success: Option<HashSet<DefId>>,
}

struct Analysis<'tcx, 'a> {
    tcx: TyCtxt<'tcx>,
    body: &'a Body<'tcx>,
    taken: HashSet<Local>,
}

impl Facts {
    pub(super) fn collect<'tcx>(tcx: TyCtxt<'tcx>, body: &Body<'tcx>) -> Option<Self> {
        if body.basic_blocks.len() > 128 || body.local_decls.len() > 256 {
            return None;
        }
        let mut taken = HashSet::new();
        for block in body.basic_blocks.iter() {
            if matches!(
                block.terminator().kind,
                TerminatorKind::InlineAsm { .. } | TerminatorKind::TailCall { .. }
            ) {
                return None;
            }
            for statement in &block.statements {
                if let StatementKind::Assign(assignment) = &statement.kind {
                    match &assignment.1 {
                        Rvalue::Ref(_, BorrowKind::Mut { .. }, place)
                        | Rvalue::RawPtr(_, place)
                        | Rvalue::Reborrow(_, _, place) => {
                            taken.insert(place.local);
                        }
                        _ => {}
                    }
                }
            }
        }
        Analysis { tcx, body, taken }.run()
    }
}

impl<'tcx> Analysis<'tcx, '_> {
    fn run(&self) -> Option<Facts> {
        let len = self.body.local_decls.len();
        let mut state = State {
            locals: vec![Value::Unknown; len],
            constraints: vec![Constraint::default(); len],
        };
        for local in self.body.args_iter() {
            self.write(&mut state, mir::Place::from(local), Value::Unknown);
        }
        let mut todo = VecDeque::from([(mir::START_BLOCK, state)]);
        let mut visited = HashSet::new();
        let mut result = Facts::default();
        let mut returns = None;
        let return_ty = self.body.return_ty();
        let success_variant = ReturnKind::of(self.tcx, return_ty)
            .and_then(|kind| kind.success(self.tcx))
            .zip(return_ty.ty_adt_def())
            .map(|(variant, adt)| adt.variant_index_with_id(variant));
        let mut success = success_variant.map(|_| HashSet::new());
        while let Some((bb, mut state)) = todo.pop_front() {
            if !visited.insert((bb, state.clone())) {
                continue;
            }
            // A budget limits path exploration in large loops. Discard the
            // entire proof on exhaustion so no incomplete path set can vote.
            if visited.len() > 192 || todo.len() > 512 {
                return None;
            }
            let block = &self.body.basic_blocks[bb];
            for stmt in &block.statements {
                match &stmt.kind {
                    StatementKind::Assign(assignment) => {
                        let result = self.rvalue(&state, &assignment.1);
                        self.write(&mut state, assignment.0, result);
                    }
                    StatementKind::StorageLive(local) | StatementKind::StorageDead(local) => {
                        self.forget(&mut state, *local);
                    }
                    StatementKind::SetDiscriminant {
                        place,
                        variant_index,
                    } => {
                        self.write(
                            &mut state,
                            **place,
                            Value::Fields(Some(*variant_index), Rc::default()),
                        );
                    }
                    // Unknown memory intrinsics can write through aliases.
                    StatementKind::Intrinsic(_) => return None,
                    _ => {}
                }
            }
            let term = block.terminator();
            match &term.kind {
                TerminatorKind::FalseEdge { real_target, .. }
                | TerminatorKind::FalseUnwind { real_target, .. } => {
                    todo.push_back((*real_target, state));
                }
                TerminatorKind::Return => {
                    let returned = self.read(&state, mir::Place::return_place());
                    if let Some(sources) = &mut success {
                        match self.resolve(&state, &returned) {
                            Value::Fields(variant, _) if variant == success_variant => {}
                            Value::Symbol(local)
                                if let Some(source) =
                                    state.constraints[local.as_usize()].return_source =>
                            {
                                sources.insert(source);
                            }
                            Value::ReturnSource(source) => {
                                sources.insert(source);
                            }
                            _ => success = None,
                        }
                    }
                    let value = self.render(&state, returned, return_ty);
                    if let Some(previous) = &mut returns {
                        if *previous != value {
                            *previous = None;
                        }
                    } else {
                        returns = Some(value);
                    }
                }
                TerminatorKind::SwitchInt { discr, targets } => {
                    let value = self.operand(&state, discr);
                    let value_type = discr.ty(&self.body.local_decls, self.tcx);
                    if let Value::Bits(bits) = self.resolve(&state, &value) {
                        todo.push_back((targets.target_for_value(bits), state));
                    } else {
                        for (bits, target) in targets.iter() {
                            let mut branch = state.clone();
                            if self.assume(&mut branch, &value, value_type, bits, true) {
                                todo.push_back((target, branch));
                            }
                        }
                        if targets.iter().all(|(bits, _)| {
                            self.assume(&mut state, &value, value_type, bits, false)
                        }) {
                            todo.push_back((targets.otherwise(), state));
                        }
                    }
                }
                TerminatorKind::Assert {
                    cond,
                    expected,
                    target,
                    unwind,
                    msg,
                } => {
                    if let mir::UnwindAction::Cleanup(cleanup) = unwind {
                        todo.push_back((*cleanup, state.clone()));
                    }
                    // Overflow assertions can be disabled by the selected
                    // profile. Our integer evaluator already rejects overflow.
                    let cond = self.operand(&state, cond);
                    if matches!(
                        **msg,
                        mir::AssertKind::Overflow(..) | mir::AssertKind::OverflowNeg(..)
                    ) || self.assume(
                        &mut state,
                        &cond,
                        self.tcx.types.bool,
                        u128::from(*expected),
                        true,
                    ) {
                        todo.push_back((*target, state));
                    }
                }
                TerminatorKind::Call {
                    func,
                    args,
                    destination,
                    target,
                    unwind,
                    fn_span,
                    ..
                } => {
                    let func_ty = func.ty(&self.body.local_decls, self.tcx);
                    let callee = match func_ty.kind() {
                        ty::FnDef(def, _) => Some(*def),
                        _ => match self.operand(&state, func) {
                            Value::Function(def) => Some(def),
                            _ => None,
                        },
                    };
                    if let Some(def) = callee {
                        let arguments: Vec<_> = args
                            .iter()
                            .map(|arg| {
                                let ty = arg.node.ty(&self.body.local_decls, self.tcx);
                                self.render(&state, self.operand(&state, &arg.node), ty)
                            })
                            .collect();
                        let span = term.source_info.span;
                        Self::record(&mut result, def, span, &arguments);
                        if *fn_span != span {
                            Self::record(&mut result, def, *fn_span, &arguments);
                        }
                    }
                    if let mir::UnwindAction::Cleanup(cleanup) = unwind {
                        todo.push_back((*cleanup, state.clone()));
                    }
                    if let Some(target) = target {
                        self.write(&mut state, *destination, Value::Unknown);
                        if let Some(def) = callee
                            && let Some(local) = destination.as_local()
                            && !self.taken.contains(&local)
                            && ReturnKind::of(self.tcx, self.body.local_decls[local].ty).is_some()
                            && function(self.tcx, def)
                            && !trait_function(self.tcx, def)
                        {
                            state.constraints[local.as_usize()].return_source = Some(def);
                        }
                        todo.push_back((*target, state));
                    }
                }
                _ => todo.extend(term.successors().map(|next| (next, state.clone()))),
            }
        }
        if let Some(returned) = returns {
            result.returned = returned;
            result.success = success;
        }
        Some(result)
    }

    fn record(result: &mut Facts, def: DefId, span: Span, arguments: &[Option<String>]) {
        use std::collections::hash_map::Entry;
        match result.calls.entry((def, span)) {
            Entry::Vacant(entry) => {
                entry.insert(arguments.to_vec());
            }
            Entry::Occupied(mut entry) => {
                for (known, actual) in entry.get_mut().iter_mut().zip(arguments) {
                    if *known != *actual {
                        *known = None;
                    }
                }
            }
        }
    }

    fn integer(&self, ty: Ty<'tcx>, bits: u128) -> Option<Integer> {
        if ty.is_integral() {
            let (size, signed) = ty.int_size_and_signed(self.tcx);
            Some(Integer::from_bits(bits, size, signed))
        } else if ty.is_bool() || ty.is_char() {
            Some(Integer::Unsigned(bits))
        } else {
            None
        }
    }

    fn resolve(&self, state: &State<'tcx>, value: &Value<'tcx>) -> Value<'tcx> {
        match value {
            Value::Symbol(local) => {
                let facts = &state.constraints[local.as_usize()];
                if let Some(bound) = &facts.value {
                    return self.resolve(state, bound);
                }
                if let Some(min) = facts.min
                    && facts.max == Some(min)
                {
                    let ty = self.body.local_decls[*local].ty;
                    return Value::Bits(ty.primitive_size(self.tcx).truncate(min.as_bits()));
                }
                if facts.mask != 0
                    && let (Some(Integer::Unsigned(min)), Some(Integer::Unsigned(max))) =
                        (facts.min, facts.max)
                    && let Some(first) = first_matching_bits(min, facts.mask, facts.bits)
                    && first <= max
                    && !first
                        .checked_add(1)
                        .and_then(|next| first_matching_bits(next, facts.mask, facts.bits))
                        .is_some_and(|second| second <= max)
                {
                    return Value::Bits(first);
                }
                value.clone()
            }
            Value::Binary(op, ty, args) => {
                let left = self.resolve(state, &args.0);
                let right = self.resolve(state, &args.1);
                self.binary(*op, *ty, left, right)
            }
            Value::Discriminant(value, ty) => {
                if let Value::Fields(Some(variant), _) = self.resolve(state, value) {
                    let bits = ty
                        .discriminant_for_variant(self.tcx, variant)
                        .map(|d| d.val);
                    return bits.map_or(Value::Unknown, Value::Bits);
                }
                discriminant(value.as_ref().clone(), *ty)
            }
            _ => value.clone(),
        }
    }

    fn render(&self, state: &State<'tcx>, value: Value<'tcx>, ty: Ty<'tcx>) -> Option<String> {
        let value = self.resolve(state, &value);
        match value {
            Value::Bits(bits) if ty.is_integral() => {
                self.integer(ty, bits).map(|value| value.argument(ty))
            }
            Value::Bits(bits) if ty.is_bool() => Some(format!("={} (bool)", bits != 0)),
            Value::Bits(bits) if ty.is_char() => Some(format!(
                "={:?} (char)",
                char::from_u32(u32::try_from(bits).ok()?)?
            )),
            Value::Bits(bits) if matches!(ty.kind(), ty::Float(_)) => {
                Some(format!("={ty}::from_bits({bits:#x})"))
            }
            Value::Fields(Some(variant), fields) if ty.is_enum() && fields.is_empty() => {
                let variant = ty.ty_adt_def()?.variant(variant);
                if !variant.fields.is_empty() {
                    return None;
                }
                Some(format!("={}", self.tcx.def_path_str(variant.def_id)))
            }
            _ => None,
        }
    }

    fn forget(&self, state: &mut State<'tcx>, local: Local) {
        state.locals[local.as_usize()] = Value::Unknown;
        let source = state.constraints[local.as_usize()].return_source;
        // Reusing the local as a new symbol must also forget references to
        // its old value in copies, predicates, and symbolic equalities.
        for value in &mut state.locals {
            forget_value(value, local, source);
        }
        for facts in &mut state.constraints {
            if facts
                .value
                .as_ref()
                .is_some_and(|value| mentions(value, local))
            {
                *facts = Constraint::default();
            }
        }
        state.constraints[local.as_usize()] = Constraint::default();
    }

    fn write(&self, state: &mut State<'tcx>, place: Place<'tcx>, value: Value<'tcx>) {
        if self.taken.contains(&place.local) {
            return;
        }
        if let Some(local) = place.as_local() {
            if value == Value::Unknown {
                self.forget(state, local);
                let ty = self.body.local_decls[local].ty;
                if ty.is_integral() || ty.is_bool() || ty.is_char() || ty.is_enum() {
                    state.locals[local.as_usize()] = Value::Symbol(local);
                }
            } else {
                state.locals[local.as_usize()] = value;
            }
        } else if !place.is_indirect() {
            // Retain aggregate fields when MIR writes a field explicitly.
            // A write invalidates an aggregate when its shape is unknown.
            let target = &mut state.locals[place.local.as_usize()];
            if !write_field(target, place.projection, value) {
                *target = Value::Unknown;
            }
        }
    }

    fn read(&self, state: &State<'tcx>, place: Place<'tcx>) -> Value<'tcx> {
        let mut value = state.locals[place.local.as_usize()].clone();
        for projection in place.projection {
            value = match (projection, self.resolve(state, &value)) {
                (PlaceElem::Field(field, _), Value::Fields(_, values)) => values
                    .get(field.as_usize())
                    .cloned()
                    .unwrap_or(Value::Unknown),
                (PlaceElem::Index(local), Value::Fields(_, values)) => {
                    match self.resolve(state, &state.locals[local.as_usize()]) {
                        Value::Bits(index) => values
                            .get(usize::try_from(index).unwrap_or(usize::MAX))
                            .cloned()
                            .unwrap_or(Value::Unknown),
                        _ => Value::Unknown,
                    }
                }
                (
                    PlaceElem::ConstantIndex {
                        offset, from_end, ..
                    },
                    Value::Fields(_, values),
                ) => {
                    let index = usize::try_from(offset).ok().and_then(|i| {
                        if from_end {
                            values.len().checked_sub(i)
                        } else {
                            Some(i)
                        }
                    });
                    index
                        .and_then(|i| values.get(i))
                        .cloned()
                        .unwrap_or(Value::Unknown)
                }
                (PlaceElem::Deref, Value::Reference(referent)) => referent.as_ref().clone(),
                (PlaceElem::Downcast(_, variant), value @ Value::Fields(Some(actual), _))
                    if variant == actual =>
                {
                    value
                }
                _ => Value::Unknown,
            };
        }
        value
    }

    fn operand(&self, state: &State<'tcx>, operand: &Operand<'tcx>) -> Value<'tcx> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => self.read(state, *place),
            Operand::Constant(constant) => {
                let ty = constant.const_.ty();
                if let ty::FnDef(def, _) = ty.kind() {
                    return Value::Function(*def);
                }
                if ty.is_integral()
                    || ty.is_bool()
                    || ty.is_char()
                    || matches!(ty.kind(), ty::Float(_))
                {
                    constant
                        .const_
                        .try_to_scalar_int()
                        .map_or(Value::Unknown, |scalar| {
                            Value::Bits(scalar.to_bits(scalar.size()))
                        })
                } else {
                    Value::Unknown
                }
            }
            Operand::RuntimeChecks(_) => Value::Unknown,
        }
    }

    fn rvalue(&self, state: &State<'tcx>, rvalue: &Rvalue<'tcx>) -> Value<'tcx> {
        match rvalue {
            Rvalue::Use(value, _) => self.operand(state, value),
            Rvalue::CopyForDeref(place) => self.read(state, *place),
            Rvalue::Ref(_, BorrowKind::Shared, place) => {
                let ty = place.ty(&self.body.local_decls, self.tcx).ty;
                if ty.is_integral() || ty.is_bool() || ty.is_char() {
                    Value::Reference(Rc::new(self.read(state, *place)))
                } else {
                    Value::Unknown
                }
            }
            Rvalue::Discriminant(place) => discriminant(
                self.read(state, *place),
                place.ty(&self.body.local_decls, self.tcx).ty,
            ),
            Rvalue::Aggregate(kind, fields) => {
                if fields.len() > 64 {
                    return Value::Unknown;
                }
                let variant = match **kind {
                    AggregateKind::Adt(_, variant, _, _, None) => Some(variant),
                    AggregateKind::Tuple | AggregateKind::Array(_) => None,
                    _ => return Value::Unknown,
                };
                Value::Fields(
                    variant,
                    Rc::new(
                        fields
                            .iter()
                            .map(|item| self.operand(state, item))
                            .collect(),
                    ),
                )
            }
            Rvalue::Repeat(operand, len) => {
                let Some(len) = len.try_to_target_usize(self.tcx) else {
                    return Value::Unknown;
                };
                if len > 64 {
                    return Value::Unknown;
                }
                Value::Fields(
                    None,
                    Rc::new(vec![self.operand(state, operand); len as usize]),
                )
            }
            Rvalue::UnaryOp(UnOp::Not, operand) => {
                let value = self.resolve(state, &self.operand(state, operand));
                let ty = operand.ty(&self.body.local_decls, self.tcx);
                if let Value::Bits(bits) = value {
                    if ty.is_bool() {
                        Value::Bits(u128::from(bits == 0))
                    } else if ty.is_integral() {
                        Value::Bits(ty.primitive_size(self.tcx).truncate(!bits))
                    } else {
                        Value::Unknown
                    }
                } else if ty.is_bool() {
                    Value::Binary(BinOp::Eq, ty, Rc::new((value, Value::Bits(0))))
                } else {
                    Value::Unknown
                }
            }
            Rvalue::BinaryOp(op, args) => {
                let left = self.resolve(state, &self.operand(state, &args.0));
                let right = self.resolve(state, &self.operand(state, &args.1));
                self.binary(
                    *op,
                    args.0.ty(&self.body.local_decls, self.tcx),
                    left,
                    right,
                )
            }
            Rvalue::Cast(CastKind::PointerCoercion(..), value, target) if target.is_fn_ptr() => {
                match self.operand(state, value) {
                    value @ Value::Function(_) => value,
                    _ => Value::Unknown,
                }
            }
            Rvalue::Cast(CastKind::IntToInt, value, target) if target.is_integral() => {
                let source = value.ty(&self.body.local_decls, self.tcx);
                if let Value::Bits(bits) = self.resolve(state, &self.operand(state, value))
                    && let Some(value) = self.integer(source, bits)
                {
                    Value::Bits(target.primitive_size(self.tcx).truncate(value.as_bits()))
                } else {
                    Value::Unknown
                }
            }
            _ => Value::Unknown,
        }
    }

    fn binary(
        &self,
        op: BinOp,
        ty: Ty<'tcx>,
        left: Value<'tcx>,
        right: Value<'tcx>,
    ) -> Value<'tcx> {
        let operation = match op {
            BinOp::Add | BinOp::AddWithOverflow => BinOpKind::Add,
            BinOp::Sub | BinOp::SubWithOverflow => BinOpKind::Sub,
            BinOp::Mul | BinOp::MulWithOverflow => BinOpKind::Mul,
            BinOp::Div => BinOpKind::Div,
            BinOp::Rem => BinOpKind::Rem,
            BinOp::BitAnd => BinOpKind::BitAnd,
            BinOp::BitOr => BinOpKind::BitOr,
            BinOp::BitXor => BinOpKind::BitXor,
            // Operand widths can differ for shifts. The HIR evaluator handles them.
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                if let (Value::Bits(left), Value::Bits(right)) = (&left, &right)
                    && let (Some(left), Some(right)) =
                        (self.integer(ty, *left), self.integer(ty, *right))
                {
                    return Value::Bits(u128::from(compare(op, left, right)));
                }
                return symbolic_binary(op, ty, left, right);
            }
            _ => return Value::Unknown,
        };
        if let (Value::Bits(left), Value::Bits(right)) = (&left, &right)
            && let (Some(left), Some(right)) = (self.integer(ty, *left), self.integer(ty, *right))
        {
            let size = ty.primitive_size(self.tcx);
            if let Some(value) = left.binary(operation, right, size) {
                let bits = Value::Bits(size.truncate(value.as_bits()));
                return if matches!(
                    op,
                    BinOp::AddWithOverflow | BinOp::SubWithOverflow | BinOp::MulWithOverflow
                ) {
                    Value::Fields(None, Rc::new(vec![bits, Value::Bits(0)]))
                } else {
                    bits
                };
            }
            return Value::Unknown;
        }
        if matches!(
            op,
            BinOp::AddWithOverflow | BinOp::SubWithOverflow | BinOp::MulWithOverflow
        ) {
            let unchecked = match op {
                BinOp::AddWithOverflow => BinOp::Add,
                BinOp::SubWithOverflow => BinOp::Sub,
                _ => BinOp::Mul,
            };
            return Value::Fields(
                None,
                Rc::new(vec![
                    symbolic_binary(unchecked, ty, left, right),
                    Value::Unknown,
                ]),
            );
        }
        symbolic_binary(op, ty, left, right)
    }

    fn assume(
        &self,
        state: &mut State<'tcx>,
        value: &Value<'tcx>,
        ty: Ty<'tcx>,
        bits: u128,
        equal: bool,
    ) -> bool {
        match self.resolve(state, value) {
            Value::Bits(actual) => (actual == bits) == equal,
            Value::Symbol(local) if equal && self.integer(ty, bits).is_some() => {
                state.constraints[local.as_usize()].value = Some(Value::Bits(bits));
                true
            }
            Value::Discriminant(inner, enum_ty) => {
                if let Value::Symbol(local) = self.resolve(state, &inner)
                    && let Some(adt) = enum_ty.ty_adt_def()
                {
                    let matches = |d: u128| (d == bits) == equal;
                    let mut variants = adt.discriminants(self.tcx).filter(|(_, d)| matches(d.val));
                    if let Some((only, _)) = variants.next()
                        && variants.next().is_none()
                    {
                        state.constraints[local.as_usize()].value =
                            Some(Value::Fields(Some(only), Rc::default()));
                    }
                }
                true
            }
            Value::Binary(op, ty, values) => {
                let (left, right) = &*values;
                self.assume_comparison(state, op, ty, left, right, (bits != 0) == equal);
                true
            }
            _ => true,
        }
    }

    fn assume_comparison(
        &self,
        state: &mut State<'tcx>,
        op: BinOp,
        ty: Ty<'tcx>,
        left: &Value<'tcx>,
        right: &Value<'tcx>,
        truth: bool,
    ) {
        use BinOp::{Eq, Ge, Gt, Le, Lt, Ne};
        if !ty.is_integral() && !ty.is_char() && !ty.is_bool() {
            return;
        }
        let left = self.resolve(state, left);
        let right = self.resolve(state, right);
        let (normalized, reversed) = match (op, truth) {
            (Eq, true) | (Ne, false) => (Eq, Eq),
            (Lt, true) | (Ge, false) => (Lt, Gt),
            (Le, true) | (Gt, false) => (Le, Ge),
            (Gt, true) | (Le, false) => (Gt, Lt),
            (Ge, true) | (Lt, false) => (Ge, Le),
            _ => return,
        };
        match (left, right) {
            (Value::Symbol(a), Value::Symbol(b)) if normalized == Eq && a != b => {
                // Order aliases so chained equalities are acyclic.
                let (earlier, later) = (a.min(b), a.max(b));
                let latest = &mut state.constraints[later.as_usize()];
                latest.value = Some(Value::Symbol(earlier));
            }
            (expression, Value::Bits(bits)) => {
                self.constrain(state, normalized, ty, &expression, bits)
            }
            (Value::Bits(bits), expression) => {
                self.constrain(state, reversed, ty, &expression, bits)
            }
            _ => {}
        }
    }

    fn constrain(
        &self,
        state: &mut State<'tcx>,
        op: BinOp,
        ty: Ty<'tcx>,
        expression: &Value<'tcx>,
        bits: u128,
    ) {
        match expression {
            Value::Symbol(local) => {
                let facts = &mut state.constraints[local.as_usize()];
                if op == BinOp::Eq {
                    facts.value = Some(Value::Bits(bits));
                    return;
                }
                if !ty.is_integral() {
                    return;
                }
                let (size, signed) = ty.int_size_and_signed(self.tcx);
                let (min, max) = Integer::limits(size, signed);
                let value = Integer::from_bits(bits, size, signed);
                let one = Integer::from_bits(1, size, signed);
                let (low, high) = match op {
                    BinOp::Lt => (Some(min), value.binary(BinOpKind::Sub, one, size)),
                    BinOp::Le => (Some(min), Some(value)),
                    BinOp::Gt => (value.binary(BinOpKind::Add, one, size), Some(max)),
                    BinOp::Ge => (Some(value), Some(max)),
                    _ => return,
                };
                if let (Some(low), Some(high)) = (low, high) {
                    facts.min = Some(facts.min.map_or(low, |old| old.max(low)));
                    facts.max = Some(facts.max.map_or(high, |old| old.min(high)));
                }
            }
            Value::Binary(inner, _, operands) if op == BinOp::Eq && ty.is_integral() => {
                let (size, _) = ty.int_size_and_signed(self.tcx);
                match (&operands.0, &operands.1) {
                    (Value::Symbol(local), Value::Bits(mask))
                        if *inner == BinOp::BitAnd && bits & !mask == 0 =>
                    {
                        let facts = &mut state.constraints[local.as_usize()];
                        facts.mask |= *mask;
                        facts.bits |= bits;
                    }
                    (Value::Symbol(local), Value::Bits(offset))
                        if matches!(inner, BinOp::Add | BinOp::Sub) =>
                    {
                        let inverse = if *inner == BinOp::Add {
                            bits.wrapping_sub(*offset)
                        } else {
                            bits.wrapping_add(*offset)
                        };
                        state.constraints[local.as_usize()].value =
                            Some(Value::Bits(size.truncate(inverse)));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

// Find the smallest number at or above the lower bound with the specified
// fixed bits. At the highest mismatch, a forced 1 raises the number. A
// forced 0 instead requires raising an unconstrained bit above the mismatch.
fn first_matching_bits(lower: u128, mask: u128, bits: u128) -> Option<u128> {
    let mismatch = (lower ^ bits) & mask;
    if mismatch == 0 {
        return Some(lower);
    }
    let highest = 1_u128 << (u128::BITS - 1 - mismatch.leading_zeros());
    let pivot = if bits & highest != 0 {
        highest
    } else {
        let available = !lower & !mask & !(highest | (highest - 1));
        1_u128.checked_shl(available.trailing_zeros())?
    };
    Some((lower & !(pivot - 1) & !mask) | (pivot & !mask) | bits)
}

fn mentions(value: &Value<'_>, local: Local) -> bool {
    match value {
        Value::Symbol(id) => *id == local,
        Value::Binary(_, _, values) => mentions(&values.0, local) || mentions(&values.1, local),
        Value::Fields(_, values) => values.iter().any(|value| mentions(value, local)),
        Value::Reference(value) | Value::Discriminant(value, _) => mentions(value, local),
        _ => false,
    }
}

fn forget_value(value: &mut Value<'_>, local: Local, source: Option<DefId>) {
    if !mentions(value, local) {
        return;
    }
    if let Value::Fields(_, fields) = value {
        // Losing a field's value leaves the enum variant intact.
        for field in Rc::make_mut(fields) {
            forget_value(field, local, source);
        }
    } else if matches!(value, Value::Symbol(_))
        && let Some(source) = source
    {
        *value = Value::ReturnSource(source);
    } else {
        *value = Value::Unknown;
    }
}

fn write_field<'tcx>(
    target: &mut Value<'tcx>,
    projection: &[PlaceElem<'tcx>],
    value: Value<'tcx>,
) -> bool {
    let Some((head, rest)) = projection.split_first() else {
        *target = value;
        return true;
    };
    match (head, target) {
        (PlaceElem::Field(field, _), Value::Fields(_, fields)) => Rc::make_mut(fields)
            .get_mut(field.as_usize())
            .is_some_and(|target| write_field(target, rest, value)),
        (PlaceElem::Downcast(_, _), target) => write_field(target, rest, value),
        _ => false,
    }
}

fn symbolic_binary<'tcx>(
    op: BinOp,
    ty: Ty<'tcx>,
    left: Value<'tcx>,
    right: Value<'tcx>,
) -> Value<'tcx> {
    // Two operands are enough for the predicates used here; cap expression
    // growth in loops and delegate larger symbolic expressions to HIR.
    let atomic = |value: &Value<'_>| matches!(value, Value::Bits(_) | Value::Symbol(_));
    if (atomic(&left) && atomic(&right))
        || matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Le | BinOp::Lt | BinOp::Ge | BinOp::Gt
        ) && (atomic(&left) || atomic(&right))
            && left != Value::Unknown
            && right != Value::Unknown
    {
        Value::Binary(op, ty, Rc::new((left, right)))
    } else {
        Value::Unknown
    }
}

fn discriminant<'tcx>(value: Value<'tcx>, ty: Ty<'tcx>) -> Value<'tcx> {
    match value {
        Value::Fields(..) | Value::Symbol(_) => Value::Discriminant(Rc::new(value), ty),
        _ => Value::Unknown,
    }
}

fn compare(op: BinOp, left: Integer, right: Integer) -> bool {
    match op {
        BinOp::Eq => left == right,
        BinOp::Ne => left != right,
        BinOp::Lt => left < right,
        BinOp::Le => left <= right,
        BinOp::Gt => left > right,
        BinOp::Ge => left >= right,
        _ => unreachable!(),
    }
}
