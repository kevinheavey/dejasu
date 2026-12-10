use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::rc::Rc;

use anyhow::{Context, Result, bail, ensure};

use crate::integer::Operation;
use crate::report::{
    Correlation, Finding, Function, Observations, PairedCall, ReturnKind, Site, SuccessfulReturn,
    UnwrappedReturn, ValuedCall,
};

struct Declaration {
    function: Function,
    parameters: Vec<String>,
    const_parameters: Vec<bool>,
    blocked: bool,
    return_kind: Option<ReturnKind>,
    success: bool,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct CallRecord {
    callee: String,
    site: Site,
    const_evaluated: bool,
    unwrapped: bool,
    arguments: Vec<String>,
}

struct Call {
    site: Site,
    const_evaluated: bool,
    unwrapped: bool,
    arguments: Vec<Argument>,
}

#[derive(Default)]
pub(crate) struct Facts {
    declarations: Vec<Declaration>,
    functions: HashMap<Function, usize>,
    identities: HashMap<String, Option<usize>>,
    escapes: HashSet<String>,
    calls: BTreeSet<CallRecord>,
    returns: HashSet<(String, String)>,
    return_sources: HashSet<(String, String)>,
    generics: HashSet<(String, usize, String)>,
    units: usize,
}

pub(crate) struct Findings {
    pub(crate) compiler_units: usize,
    pub(crate) findings: Vec<Finding>,
    pub(crate) correlated_parameters: Vec<Correlation>,
    pub(crate) always_unwrapped_returns: Vec<UnwrappedReturn>,
    pub(crate) always_successful_returns: Vec<SuccessfulReturn>,
}

impl Facts {
    pub(crate) fn read(directory: &Path) -> Result<Self> {
        let mut facts = Self::default();
        let mut files = fs::read_dir(directory)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        files.retain(|path| path.extension().is_some_and(|suffix| suffix == "tsv"));
        files.sort();
        for path in files {
            let file = File::open(&path)
                .with_context(|| format!("open compiler facts at {}", path.display()))?;
            for (line_number, line) in BufReader::new(file).lines().enumerate() {
                let line = line?;
                let fields = line.split('\t').map(decode).collect::<Result<Vec<_>>>()?;
                facts.record(&fields).with_context(|| {
                    format!(
                        "read compiler facts at {}:{}",
                        path.display(),
                        line_number + 1
                    )
                })?;
            }
        }
        ensure!(
            facts.units != 0,
            "the compiler wrapper did not analyze any workspace targets"
        );
        Ok(facts)
    }

    fn record(&mut self, fields: &[String]) -> Result<()> {
        let Some((tag, fields)) = fields.split_first() else {
            bail!("empty compiler record")
        };
        match (tag.as_str(), fields) {
            ("unit", [_, _]) => self.units += 1,
            (
                "def",
                [
                    identity,
                    package,
                    file,
                    line,
                    column,
                    function,
                    implicit,
                    types,
                    return_kind,
                    success,
                    parameters @ ..,
                ],
            ) => {
                let function = Function {
                    package: package.clone(),
                    site: site(file, line, column)?,
                    function: function.clone(),
                };
                let return_kind = match return_kind.as_str() {
                    "Option" => Some(ReturnKind::Option),
                    "Result" => Some(ReturnKind::Result),
                    "" => None,
                    _ => bail!("invalid return type {return_kind:?}"),
                };
                self.declare(
                    identity,
                    Declaration {
                        function,
                        parameters: parameters.to_vec(),
                        const_parameters: types.bytes().map(|flag| flag == b'1').collect(),
                        blocked: *implicit == "1",
                        return_kind,
                        success: *success == "1",
                    },
                );
            }
            ("escape" | "external", [identity]) => {
                self.escapes.insert(identity.clone());
            }
            ("return", [identity, value]) => {
                self.returns.insert((identity.clone(), value.clone()));
            }
            ("return-source", [identity, source]) => {
                self.return_sources
                    .insert((identity.clone(), source.clone()));
            }
            ("generic", [identity, index, value]) => {
                self.generics.insert((
                    identity.clone(),
                    index.parse().context("read const parameter index")?,
                    value.clone(),
                ));
            }
            (
                "call",
                [
                    callee,
                    file,
                    line,
                    column,
                    context,
                    unwrapped,
                    arguments @ ..,
                ],
            ) => {
                let const_evaluated = match context.as_str() {
                    "0" => false,
                    "1" => true,
                    _ => bail!("invalid evaluation context {context:?}"),
                };
                self.calls.insert(CallRecord {
                    callee: callee.clone(),
                    site: site(file, line, column)?,
                    const_evaluated,
                    unwrapped: *unwrapped == "1",
                    arguments: arguments.to_vec(),
                });
            }
            _ => bail!("invalid compiler record {tag:?}"),
        }
        Ok(())
    }

    fn declare(&mut self, identity: &str, declaration: Declaration) {
        let index = match self.functions.entry(declaration.function.clone()) {
            Entry::Occupied(entry) => {
                let index = *entry.get();
                let previous = &mut self.declarations[index];
                previous.blocked |=
                    declaration.blocked || previous.parameters != declaration.parameters;
                previous.success &= declaration.success;
                if previous.return_kind != declaration.return_kind {
                    previous.return_kind = None;
                }
                for (eligible, flag) in previous
                    .const_parameters
                    .iter_mut()
                    .zip(declaration.const_parameters)
                {
                    *eligible &= flag;
                }
                index
            }
            Entry::Vacant(entry) => {
                let index = self.declarations.len();
                entry.insert(index);
                self.declarations.push(declaration);
                index
            }
        };
        let previous = self
            .identities
            .entry(identity.to_owned())
            .or_insert(Some(index));
        if *previous != Some(index) {
            if let Some(other) = previous.take() {
                self.declarations[other].blocked = true;
            }
            self.declarations[index].blocked = true;
        }
    }

    fn resolve_calls(&mut self) -> Result<Vec<Vec<Call>>> {
        let mut calls: Vec<_> = (0..self.declarations.len()).map(|_| Vec::new()).collect();
        for raw in std::mem::take(&mut self.calls) {
            let Some(index) = self.index(&raw.callee) else {
                continue;
            };
            if raw.arguments.len() != self.declarations[index].parameters.len() {
                self.declarations[index].blocked = true;
                continue;
            }
            let arguments = raw
                .arguments
                .iter()
                .map(|text| self.argument(text))
                .collect::<Result<_>>()?;
            calls[index].push(Call {
                site: raw.site,
                const_evaluated: raw.const_evaluated,
                unwrapped: raw.unwrapped,
                arguments,
            });
        }
        Ok(calls)
    }

    fn index(&self, identity: &str) -> Option<usize> {
        self.identities.get(identity).copied().flatten()
    }

    fn successful_returns(&self) -> Vec<bool> {
        let mut eligible: Vec<_> = self
            .declarations
            .iter()
            .map(|def| def.success && def.return_kind.is_some())
            .collect();
        let mut dependencies = vec![HashSet::new(); eligible.len()];
        for (identity, source) in &self.return_sources {
            if let Some(index) = self.index(identity) {
                if let Some(source) = self.index(source) {
                    dependencies[index].insert(source);
                } else {
                    eligible[index] = false;
                }
            }
        }
        let mut dependents = vec![Vec::new(); eligible.len()];
        let mut remaining = vec![0; eligible.len()];
        let mut ready = VecDeque::new();
        for (index, sources) in dependencies.into_iter().enumerate() {
            if eligible[index] {
                remaining[index] = sources.len();
                for source in sources {
                    dependents[source].push(index);
                }
                if remaining[index] == 0 {
                    ready.push_back(index);
                }
            }
        }
        let mut proven = vec![false; eligible.len()];
        while let Some(index) = ready.pop_front() {
            proven[index] = true;
            for &dependent in &dependents[index] {
                remaining[dependent] -= 1;
                if remaining[dependent] == 0 {
                    ready.push_back(dependent);
                }
            }
        }
        proven
    }

    fn argument(&self, text: &str) -> Result<Argument> {
        match text.as_bytes().first() {
            Some(b'=') => Ok(Argument::Exact(Rc::from(&text[1..]))),
            Some(b'$') => Ok(Argument::Source(Node::Return(Rc::from(&text[1..])))),
            Some(prefix @ (b'@' | b'&')) => {
                let (identity, position) = text[1..]
                    .split_once('|')
                    .context("invalid parameter reference")?;
                let position = position.parse::<usize>().context("read parameter index")?;
                let Some(index) = self.index(identity) else {
                    return Ok(Argument::Unknown);
                };
                let node = if *prefix == b'&' {
                    Node::Generic(index, position)
                } else if position < self.declarations[index].parameters.len() {
                    Node::Parameter(index, position)
                } else {
                    return Ok(Argument::Unknown);
                };
                Ok(Argument::Source(node))
            }
            Some(b'#') => {
                let (header, operands) = text[1..]
                    .split_once(':')
                    .context("invalid integer expression")?;
                let header: Vec<_> = header.split(',').collect();
                let [operator, bits, signed, rust_type, left_length] = header.as_slice() else {
                    bail!("invalid integer expression header")
                };
                let operation = Operation::parse(operator, bits, signed, rust_type)?;
                let left_length = left_length.parse().context("read left operand length")?;
                let (left, right) = operands
                    .split_at_checked(left_length)
                    .context("invalid left operand length")?;
                Ok(Argument::Integer(
                    operation,
                    Box::new([self.argument(left)?, self.argument(right)?]),
                ))
            }
            _ => Ok(Argument::Unknown),
        }
    }

    pub(crate) fn findings(mut self) -> Result<Findings> {
        for identity in &self.escapes {
            if let Some(index) = self.index(identity) {
                self.declarations[index].blocked = true;
            }
        }
        let calls = self.resolve_calls()?;
        let solver = Solver::solve(&self, &calls);
        let successful_returns = self.successful_returns();
        let mut report = Findings {
            compiler_units: self.units,
            findings: Vec::new(),
            correlated_parameters: Vec::new(),
            always_unwrapped_returns: Vec::new(),
            always_successful_returns: Vec::new(),
        };
        let mut declarations: Vec<_> = self.declarations.into_iter().enumerate().collect();
        declarations.sort_by(|(_, a), (_, b)| a.function.cmp(&b.function));
        for (index, declaration) in declarations {
            if declaration.blocked {
                continue;
            }
            let calls = &calls[index];
            if let Some(return_type) = declaration.return_kind {
                if !calls.is_empty() && calls.iter().all(|call| call.unwrapped) {
                    report.always_unwrapped_returns.push(UnwrappedReturn {
                        function: declaration.function.clone(),
                        return_type,
                        calls: call_sites(calls),
                    });
                }
                if successful_returns[index] {
                    report.always_successful_returns.push(SuccessfulReturn {
                        function: declaration.function.clone(),
                        return_type,
                        variant: return_type.success_variant(),
                    });
                }
            }
            if calls.iter().all(|call| call.const_evaluated) {
                continue;
            }
            let mut varying = Vec::new();
            for (position, name) in declaration.parameters.iter().enumerate() {
                if name.is_empty() || name == "self" {
                    continue;
                }
                let Some(proof) = solver.proven_calls(index, position, calls) else {
                    continue;
                };
                let observations = match proof {
                    Proof::Single(value) => Observations::Single {
                        value,
                        calls: call_sites(calls),
                    },
                    Proof::Multiple { values, evidence } => {
                        if !declaration.const_parameters[position] {
                            continue;
                        }
                        let two_values = values.len() == 2;
                        let observations = Observations::Multiple {
                            values,
                            calls: calls
                                .iter()
                                .zip(&evidence)
                                .map(|(call, value)| ValuedCall {
                                    site: call.site.clone(),
                                    value: value.clone(),
                                })
                                .collect::<BTreeSet<_>>()
                                .into_iter()
                                .collect(),
                        };
                        if two_values {
                            varying.push((name, evidence));
                        }
                        observations
                    }
                };
                report.findings.push(Finding {
                    function: declaration.function.clone(),
                    parameter: name.clone(),
                    const_generic_eligible: declaration.const_parameters[position],
                    observations,
                });
            }
            for (index, (left, left_values)) in varying.iter().enumerate() {
                for (right, right_values) in &varying[index + 1..] {
                    if let Some(pair) = correlate(
                        &declaration.function,
                        left,
                        right,
                        calls,
                        left_values,
                        right_values,
                    ) {
                        report.correlated_parameters.push(pair);
                    }
                }
            }
        }
        Ok(report)
    }
}

fn call_sites(calls: &[Call]) -> Vec<Site> {
    calls
        .iter()
        .map(|call| call.site.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn site(file: &str, line: &str, column: &str) -> Result<Site> {
    Ok(Site {
        file: file.to_owned(),
        line: line.parse().context("read source line")?,
        column: column.parse().context("read source column")?,
    })
}

fn decode(field: &str) -> Result<String> {
    let mut separated = field.split('%');
    let mut decoded = separated.next().unwrap_or_default().to_owned();
    for part in separated {
        let (code, rest) = part
            .split_at_checked(2)
            .context("invalid compiler field escape")?;
        decoded.push(match code {
            "25" => '%',
            "09" => '\t',
            "0D" => '\r',
            "0A" => '\n',
            _ => bail!("invalid compiler field escape %{code}"),
        });
        decoded.push_str(rest);
    }
    Ok(decoded)
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Node {
    Parameter(usize, usize),
    Generic(usize, usize),
    Return(Rc<str>),
}

enum Argument {
    Unknown,
    Exact(Rc<str>),
    Source(Node),
    Integer(Operation, Box<[Argument; 2]>),
}

#[derive(Clone, PartialEq, Eq)]
enum Value {
    Exact(Rc<str>),
    Dynamic,
}

impl Value {
    fn from_record(value: &str) -> Self {
        value
            .strip_prefix('=')
            .map_or(Self::Dynamic, |value| Self::Exact(Rc::from(value)))
    }
}

impl Argument {
    fn sources(&self, visit: &mut impl FnMut(&Node)) {
        match self {
            Self::Source(node) => visit(node),
            Self::Integer(_, operands) => {
                operands[0].sources(visit);
                operands[1].sources(visit);
            }
            Self::Exact(_) | Self::Unknown => {}
        }
    }

    fn evaluate(&self, values: &HashMap<Node, Value>) -> Option<Value> {
        match self {
            Self::Exact(value) => Some(Value::Exact(value.clone())),
            Self::Unknown => Some(Value::Dynamic),
            Self::Source(node) => values.get(node).cloned(),
            Self::Integer(operation, operands) => {
                let left = operands[0].evaluate(values);
                let right = operands[1].evaluate(values);
                match (left, right) {
                    (Some(Value::Dynamic), _) | (_, Some(Value::Dynamic)) => Some(Value::Dynamic),
                    (Some(Value::Exact(left)), Some(Value::Exact(right))) => Some(
                        operation
                            .evaluate(&left, &right)
                            .map_or(Value::Dynamic, |value| Value::Exact(Rc::from(value))),
                    ),
                    _ => None,
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct ArgumentSite {
    function: usize,
    call: usize,
    position: usize,
}

enum Proof {
    Single(Rc<str>),
    Multiple {
        values: Vec<Rc<str>>,
        evidence: Vec<Rc<str>>,
    },
}

#[derive(Default)]
struct Solver {
    values: HashMap<Node, Value>,
    pending: VecDeque<Node>,
}

impl Solver {
    fn solve(facts: &Facts, calls: &[Vec<Call>]) -> Self {
        let mut solver = Self::default();
        let mut successors = HashMap::<Node, Vec<ArgumentSite>>::new();
        for (identity, value) in &facts.returns {
            solver.join(
                Node::Return(Rc::from(identity.as_str())),
                Value::from_record(value),
            );
        }
        for (identity, position, value) in &facts.generics {
            if let Some(index) = facts.index(identity) {
                solver.join(Node::Generic(index, *position), Value::from_record(value));
            }
        }
        for (function, sites) in calls.iter().enumerate() {
            for (call, site) in sites.iter().enumerate() {
                for (position, argument) in site.arguments.iter().enumerate() {
                    argument.sources(&mut |node| {
                        successors
                            .entry(node.clone())
                            .or_default()
                            .push(ArgumentSite {
                                function,
                                call,
                                position,
                            });
                    });
                    if let Some(value) = argument.evaluate(&solver.values) {
                        solver.join(Node::Parameter(function, position), value);
                    }
                }
            }
        }
        for (index, declaration) in facts.declarations.iter().enumerate() {
            if declaration.blocked {
                for position in 0..declaration.parameters.len() {
                    solver.join(Node::Parameter(index, position), Value::Dynamic);
                }
            }
        }
        for node in successors.keys() {
            if let Node::Generic(index, _) = node
                && facts.declarations[*index].blocked
            {
                solver.join(node.clone(), Value::Dynamic);
            }
        }
        solver.propagate(&successors, calls);
        // Cycles without a literal input and parameters without an observed
        // caller cannot establish an exact value.
        for node in successors.keys() {
            if !solver.values.contains_key(node) {
                solver.join(node.clone(), Value::Dynamic);
            }
        }
        solver.propagate(&successors, calls);
        solver
    }

    fn join(&mut self, node: Node, value: Value) {
        match self.values.entry(node.clone()) {
            Entry::Vacant(entry) => {
                entry.insert(value);
            }
            Entry::Occupied(mut entry) => {
                if *entry.get() == Value::Dynamic || *entry.get() == value {
                    return;
                }
                entry.insert(Value::Dynamic);
            }
        }
        self.pending.push_back(node);
    }

    fn propagate(&mut self, successors: &HashMap<Node, Vec<ArgumentSite>>, calls: &[Vec<Call>]) {
        while let Some(node) = self.pending.pop_front() {
            if let Some(sites) = successors.get(&node) {
                for &ArgumentSite {
                    function,
                    call,
                    position,
                } in sites
                {
                    let argument = &calls[function][call].arguments[position];
                    if let Some(value) = argument.evaluate(&self.values) {
                        self.join(Node::Parameter(function, position), value);
                    }
                }
            }
        }
    }

    fn proven_calls(&self, function: usize, position: usize, calls: &[Call]) -> Option<Proof> {
        if let Some(Value::Exact(value)) = self.values.get(&Node::Parameter(function, position)) {
            return Some(Proof::Single(value.clone()));
        }
        // A varying upstream parameter cannot prove an exact value at a
        // forwarding call site, even if all of its own callers pass constants.
        let mut distinct = BTreeSet::new();
        let mut evidence = Vec::with_capacity(calls.len());
        for call in calls {
            let Value::Exact(value) = call.arguments[position].evaluate(&self.values)? else {
                return None;
            };
            distinct.insert(value.clone());
            evidence.push(value);
        }
        if distinct.len() <= 1 {
            return distinct.pop_first().map(Proof::Single);
        }
        Some(Proof::Multiple {
            values: distinct.into_iter().collect(),
            evidence,
        })
    }
}

fn correlate(
    function: &Function,
    left: &str,
    right: &str,
    calls: &[Call],
    left_values: &[Rc<str>],
    right_values: &[Rc<str>],
) -> Option<Correlation> {
    let mut distinct = BTreeSet::new();
    let mut evidence = BTreeSet::new();
    // Pair arguments from the same compiler record. A macro can lower
    // multiple calls to the same source location.
    for ((call, left), right) in calls.iter().zip(left_values).zip(right_values) {
        let values = [left.clone(), right.clone()];
        distinct.insert(values.clone());
        if distinct.len() > 2 {
            return None;
        }
        evidence.insert(PairedCall {
            site: call.site.clone(),
            values,
        });
    }
    let values = distinct.into_iter().collect::<Vec<_>>().try_into().ok()?;
    Some(Correlation {
        function: function.clone(),
        parameters: [left.to_owned(), right.to_owned()],
        values,
        calls: evidence.into_iter().collect(),
    })
}
