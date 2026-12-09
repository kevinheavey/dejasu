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

From the target workspace root, omit `--manifest-path`. The default audit
checks libraries, binaries, tests, examples, and benches on the host with
default, all, and no default features. Repeat `--target`, `--feature-profile`,
or `--build-profile` to select a build matrix. Dejasu combines the call sites
from all selected builds. `--extra-manifest PATH` adds another Cargo workspace.
Cargo builds into a temporary directory. The JSON report includes the build
matrix and every observed call site for each finding.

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
evaluated by rustc. Conflicting or unproven values suppress a finding. Trait
methods and functions used as values are also excluded. The analysis skips
doctests and does not infer values from runtime control flow or enumerate
every Cargo feature combination. Review findings before changing signatures.

## Tests

```sh
python3 -m unittest discover -s tests
```
