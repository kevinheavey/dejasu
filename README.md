# dejasu

Dejasu finds Rust function parameters whose values are proven across
the observed call sites in a Cargo workspace. It also finds `Option` and
`Result` returns that callers always unwrap or that can only return the
success variant. It uses rustc to resolve functions and methods across crates.

## Run an audit

Build Dejasu with rustup and the toolchain in `rust-toolchain.toml`, which
includes `rustc-dev`. The executable bundles its compiler wrapper and uses
the Rust toolchain it was built with. The workspace being audited needs a
current `Cargo.lock` and its usual build prerequisites.

From the Dejasu checkout, install the command with Cargo.

```sh
cargo install --path . --locked
```

```sh
dejasu --manifest-path /path/to/workspace/Cargo.toml
dejasu --manifest-path /path/to/workspace/Cargo.toml --json > findings.json
```

From the target workspace root, omit `--manifest-path`. By default, Dejasu
uses Cargo's default target selection on the host. Use `--tests` to check
Cargo test targets or `--all-targets` to include libraries, binaries, tests,
examples, and benches. Dejasu checks default, all, and no default features.
Use `--target TRIPLE` to check a different compilation target with its
installed Rust libraries and build prerequisites.

Repeat `--target` to combine call evidence across the named targets in one
report. The host is included when named explicitly. Repeat `--feature-profile`
or `--build-profile` to add configurations. Findings describe the completed
build matrix, which both output formats report. `--extra-manifest PATH` adds
another Cargo workspace. Cargo uses a shared temporary target directory for
the audit.

## Specialization candidates

Every observed call must have a single proven argument in its build.
Dejasu skips functions whose observed calls are all in const-evaluated
contexts, such as const and static initializers and inline const blocks.
A call in an ordinary `const fn` body can still run at runtime.
Dejasu reports a parameter with one proven value regardless of its type.
It reports a parameter with multiple proven values when its declared type
supports stable Rust const generics. These types are integers, `bool`, and
`char`, including aliases for those types.

JSON findings give a `value` for a single-value parameter and a `values` list
with call evidence for a multi-value parameter. A source location can appear
more than once when the audit observes different values there. JSON includes
`const_generic_eligible` in each finding.

The report finds correlated const-generic parameter pairs when both take
two values and every observed call uses one of the same two combinations.
JSON includes the combinations and their call evidence in
`correlated_parameters`.

## Return checks

- `always_unwrapped_returns` lists functions with at least one observed call
  where every caller immediately consumes the return with the standard
  `.unwrap()` or `.expect()`. The check also recognizes a simple immutable
  binding unwrapped by the next expression. Calls that propagate an error with
  `?`, handle the variants, or use a fallback prevent this finding.
- `always_successful_returns` lists functions proved to return `Some` or `Ok`
  on every normal return path. Dejasu checks the outer variant even when the
  payload is dynamic, and follows calls to other proved workspace functions.
  An unknown path or a possible `None` or `Err` prevents this finding. A
  function may still panic or diverge.

The checks run by default and report independently. Both use the selected
build matrix and skip declared external APIs and functions whose references
escape to potentially unknown callers.

## External APIs

List library packages with supported downstream callers in the workspace
manifest. `--open-package NAME` adds a library to the list for one run.

```toml
[workspace.metadata.dejasu]
external-api = ["my-public-library"]
```

Dejasu excludes functions reachable through these library exports, including
re-exports and public methods on types exposed in signatures. Internal
cross-crate `pub` functions remain eligible.

## Scope

Findings describe the compiled workspace and the selected build matrix.
Dejasu recognizes literals, unit enum variants, and scalar named constants
evaluated by rustc. It evaluates built-in integer arithmetic, bit operations,
and integer casts on known operands. It can also determine the result of an
`if` or `match` expression when all branches that produce a value agree.

Dejasu also follows facts through the compiler's control-flow representation
(MIR). It can propagate exact values and relationships through assignments,
matching and non-matching branches, assertions, simple loops, and labeled
exits. It can combine integer bounds with known bits. It follows fields,
tuples, array elements, and shared borrows of tracked scalars when their storage
is understood. Floating-point literals and named constants are reported by
their exact bits.

Call-site facts can carry integer expressions, integer const arguments, and
constant return summaries across function boundaries. They can also resolve
an immutable local function pointer whose uses are all calls to that function.
Known array lengths, concrete `size_of` calls, and simple inline constant
expressions contribute direct evidence.

Unproven values suppress a finding. Values must agree within a compiled call
site. Arithmetic that may overflow or panic stays unknown. MIR analysis uses
a bounded path budget and discards its proof if it cannot cover the body.
Escaping callbacks, dynamic trait dispatch, and mutable aliases are handled
conservatively. The audit skips doctests and checks the selected Cargo feature
combinations. Review findings before changing signatures and preserve any
side effects in the arguments.

## Tests

```sh
cargo test --locked
```
