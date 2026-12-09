# dejasu

Flags de facto constants in Rust code. Dejasu finds function parameters that
receive the same value at every observed call site in a Cargo workspace. It
uses rustc to resolve functions and methods across crates and follows values
forwarded through immutable locals and other parameters.

## Run an audit

Use Python 3.9 or newer and rustup. The compiler driver uses the Rust version
and `rustc-dev` component specified in `rust-toolchain.toml`. The workspace
being audited needs a current `Cargo.lock` and its usual build prerequisites.

```sh
python3 /path/to/dejasu/dejasu.py --manifest-path /path/to/workspace/Cargo.toml
python3 /path/to/dejasu/dejasu.py --manifest-path /path/to/workspace/Cargo.toml --json > fixed-parameters.json
```

From the target workspace root, omit `--manifest-path`. By default, Dejasu
explicitly selects the host compilation target. It checks libraries,
binaries, tests, examples, and benches with default, all, and no default
features. Use `--target TRIPLE` to check a different compilation target with
its installed Rust libraries and build prerequisites.

Repeat `--target` to combine call evidence across the named targets in one
report. The host is included when named explicitly. Repeat `--feature-profile`
or `--build-profile` to add configurations. Findings describe the completed
build matrix, which both output formats report. JSON gives every observed call
site for each finding. `--extra-manifest PATH` adds another Cargo workspace.
Cargo builds into a temporary directory.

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
evaluated by rustc. It also uses exact facts from enclosing branches, such as
`if n == 8`, `matches!(mode, Mode::Fast)`, and single-value match arms. This
works for immutable bindings and their directly owned fields. Comparisons use
built-in scalar equality or compiler-marked structural equality for enums.

Conflicting or unproven values suppress a finding. Dejasu limits branch facts
to the code guarded by the condition. Trait methods and functions used as
values are also excluded. The audit skips doctests and checks the selected
Cargo feature combinations. Review findings before changing signatures.

## Tests

```sh
python3 -m unittest discover -s tests
```
