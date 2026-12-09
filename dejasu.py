#!/usr/bin/env python3
"""Report Rust function parameters with one value at all observed call sites."""

import argparse
from collections import defaultdict, deque
from dataclasses import dataclass
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from urllib.parse import unquote


TOOL_ROOT = Path(__file__).resolve().parent
DRIVER = TOOL_ROOT / "dejasu-driver.rs"
FEATURE_ARGS = {"default": [], "all": ["--all-features"], "no-default": ["--no-default-features"]}
LIBRARY_TARGETS = {"lib", "rlib", "dylib"}
DYNAMIC = object()


def output(command, cwd, env=None):
    return subprocess.check_output(command, cwd=cwd, env=env, text=True).strip()


def cargo_workspace(cargo, manifest, env, extra_roots):
    metadata = json.loads(output(
        [cargo, "metadata", "--no-deps", "--locked", "--format-version", "1", "--manifest-path", str(manifest)],
        manifest.parent,
        env,
    ))
    members = set(metadata["workspace_members"])
    packages = {
        package["name"]: package
        for package in metadata["packages"]
        if package["id"] in members
    }
    config = (metadata.get("metadata") or {}).get("dejasu", {})
    if not isinstance(config, dict):
        raise ValueError(f"{manifest}: workspace.metadata.dejasu must be a table")
    roots = config.get("external-api", [])
    if not isinstance(roots, list) or not all(isinstance(name, str) for name in roots):
        raise ValueError(f"{manifest}: workspace.metadata.dejasu.external-api must list library package names")
    roots = set(roots) | (extra_roots & packages.keys())
    for name in sorted(roots):
        if name not in packages or not any(LIBRARY_TARGETS.intersection(target["kind"]) for target in packages[name]["targets"]):
            raise ValueError(f"{manifest}: external API package {name!r} must be a workspace member with a Rust library target")
    paths = {name: Path(package["manifest_path"]).resolve().parent for name, package in packages.items()}
    return paths, roots


def compiler(root, work):
    rustc = output(["rustup", "which", "rustc"], TOOL_ROOT)
    cargo = output(["rustup", "which", "cargo"], TOOL_ROOT)
    host = next(line.removeprefix("host: ") for line in output([rustc, "-vV"], root).splitlines() if line.startswith("host: "))
    sysroot = Path(output([rustc, "--print", "sysroot"], root))
    driver = work / ("driver.exe" if os.name == "nt" else "driver")
    # rustc-private is needed only to build the wrapper. Audit the project
    # with its ordinary compiler feature gates and lint levels.
    subprocess.run(
        [rustc, "--edition=2024", "-Dwarnings", str(DRIVER), "-L", f"native={sysroot / 'lib'}", "-o", str(driver)],
        cwd=root,
        env={**os.environ, "RUSTC_BOOTSTRAP": "1"},
        check=True,
    )
    env = {
        **os.environ,
        "RUSTC": rustc,
        "RUSTC_WRAPPER": str(driver),
        "RUSTC_WORKSPACE_WRAPPER": "",
        "CARGO_INCREMENTAL": "0",
        "DEJASU_ROOT": str(root),
        "DEJASU_FACTS": str(work),
    }
    for key, paths in {
        "LD_LIBRARY_PATH": [sysroot / "lib"],
        "DYLD_LIBRARY_PATH": [sysroot / "lib"],
        "PATH": [sysroot / "bin", sysroot / "lib"],
    }.items():
        env[key] = os.pathsep.join([*(str(path) for path in paths), env.get(key, "")]).rstrip(os.pathsep)
    return cargo, host, env


@dataclass
class Declaration:
    package: str
    file: str
    line: int
    column: int
    name: str
    parameters: tuple[str, ...]
    blocked: bool


def records(work):
    for path in sorted(work.glob("*.tsv")):
        with path.open(encoding="utf-8") as stream:
            for line in stream:
                yield [unquote(field) for field in line.rstrip("\n").split("\t")]


def findings(work):
    declarations = {}
    identities = {}
    escapes = set()
    calls = set()
    units = 0
    for tag, *fields in records(work):
        if tag == "unit":
            units += 1
        elif tag == "def":
            identity, package, file, line, column, name, implicit, *parameters = fields
            key = package, file, int(line), int(column), name
            names = tuple(parameters)
            blocked = implicit == "1"
            if key in declarations:
                previous = declarations[key]
                previous.blocked |= blocked or previous.parameters != names
            else:
                declarations[key] = Declaration(*key, names, blocked)
            if identity in identities and identities[identity] != key:
                previous = identities[identity]
                if previous is not None:
                    declarations[previous].blocked = True
                declarations[key].blocked = True
                identities[identity] = None
            else:
                identities[identity] = key
        elif tag in {"escape", "external"}:
            escapes.add(fields[0])
        elif tag == "call":
            callee, file, line, column, *arguments = fields
            calls.add((callee, file, int(line), int(column), tuple(arguments)))
        else:
            raise ValueError(f"unknown compiler record {tag!r}")

    if not units:
        raise ValueError("the compiler wrapper did not analyze any workspace targets")
    for identity in escapes:
        if (key := identities.get(identity)) is not None:
            declarations[key].blocked = True

    # A parameter gains information from literal arguments and from immutable
    # parameters forwarded by its callers. An unresolved value or conflicting
    # values make it dynamic. Solve the graph to a fixed point so recursion
    # and call order cannot hide a differing or unproven value.
    values = {}
    successors = defaultdict(set)
    references = defaultdict(set)
    pending = deque()

    def join(parameter, value):
        old = values.get(parameter)
        if old is DYNAMIC or old == value:
            return
        values[parameter] = value if old is None else DYNAMIC
        pending.append(parameter)

    for identity, file, line, column, arguments in calls:
        key = identities.get(identity)
        if key is None:
            continue
        declaration = declarations[key]
        if len(arguments) != len(declaration.parameters):
            declaration.blocked = True
            continue
        for index, argument in enumerate(arguments):
            parameter = key, index
            references[parameter].add((file, line, column))
            if argument.startswith("="):
                join(parameter, argument[1:])
            elif argument.startswith("@"):
                caller, position = argument[1:].split("|")
                source = identities.get(caller)
                if source is None or int(position) >= len(declarations[source].parameters):
                    join(parameter, DYNAMIC)
                else:
                    successors[source, int(position)].add(parameter)
            else:
                join(parameter, DYNAMIC)

    def propagate():
        while pending:
            parameter = pending.popleft()
            for dest in successors.get(parameter, ()):
                join(dest, values[parameter])

    for key, declaration in declarations.items():
        if declaration.blocked:
            for index in range(len(declaration.parameters)):
                join((key, index), DYNAMIC)
    propagate()
    # A forwarding cycle with no literal input is unproven. That also applies
    # to an argument inherited from an entry point or an unobserved caller.
    for source in successors:
        if source not in values:
            join(source, DYNAMIC)
    propagate()

    result = []
    for key, declaration in sorted(declarations.items()):
        if declaration.blocked:
            continue
        for index, name in enumerate(declaration.parameters):
            parameter = key, index
            value = values.get(parameter)
            if not name or name == "self" or not isinstance(value, str) or parameter not in references:
                continue
            result.append({
                "package": declaration.package,
                "function": declaration.name,
                "file": declaration.file,
                "line": declaration.line,
                "column": declaration.column,
                "parameter": name,
                "value": value,
                "calls": [
                    {"file": file, "line": line, "column": column}
                    for file, line, column in sorted(references[parameter])
                ],
            })
    return units, result


def audit(args):
    manifests = list(dict.fromkeys(path.resolve(strict=True) for path in [args.manifest_path, *args.extra_manifest]))
    root = manifests[0].parent
    features = list(dict.fromkeys(args.feature_profile or ["default", "all", "no-default"]))
    profiles = list(dict.fromkeys(args.build_profile or ["dev"]))
    with tempfile.TemporaryDirectory(prefix="dejasu-") as temporary:
        work = Path(temporary)
        cargo, host, env = compiler(root, work)
        targets = list(dict.fromkeys(args.target or [host]))
        extra_roots = set(args.open_package)
        members = set()
        external_packages = set()
        external_paths = set()
        for manifest in manifests:
            paths, roots = cargo_workspace(cargo, manifest, env, extra_roots)
            members.update(paths.values())
            external_packages.update(roots)
            external_paths.update(paths[name] for name in roots)
        if missing := extra_roots - external_packages:
            raise ValueError(f"--open-package names packages outside the selected workspaces: {', '.join(sorted(missing))}")
        (work / "members").write_text(
            "".join(f"{int(member in external_paths)}\t{member}\n" for member in sorted(members)), encoding="utf-8"
        )

        coverage = []
        for manifest in manifests:
            for target in targets:
                for profile in profiles:
                    for feature_profile in features:
                        cmd = [
                            cargo, "check", "--workspace", "--all-targets", "--locked", "--quiet",
                            "--manifest-path", str(manifest), "--target-dir", str(work / "target"),
                            "--target", target, "--profile", profile, *FEATURE_ARGS[feature_profile],
                        ]
                        if args.offline:
                            cmd.append("--offline")
                        print(f"Checking {manifest} on {target} ({profile}, {feature_profile} features)", file=sys.stderr)
                        subprocess.run(cmd, cwd=manifest.parent, env=env, check=True)
                        coverage.append({
                            "manifest": str(manifest),
                            "target": target,
                            "features": feature_profile,
                            "profile": profile,
                        })
        units, result = findings(work)
    return {"coverage": coverage, "external_api": sorted(external_packages), "compiler_units": units, "findings": result}


def main():
    parser = argparse.ArgumentParser(prog="dejasu", description=__doc__)
    parser.add_argument("--manifest-path", type=Path, default=Path("Cargo.toml"), help="Cargo manifest to audit (default: ./Cargo.toml)")
    parser.add_argument("--extra-manifest", type=Path, action="append", default=[], help="Also check this standalone Cargo workspace")
    parser.add_argument("--target", action="append", help="Compilation target to check. Repeat to combine targets (default: host)")
    parser.add_argument("--feature-profile", choices=FEATURE_ARGS, action="append", help="Repeat to combine profiles (default: all three)")
    parser.add_argument("--build-profile", choices=["dev", "release"], action="append", help="Repeat to combine dev and release builds (default: dev)")
    parser.add_argument("--offline", action="store_true", help="Run Cargo check offline")
    parser.add_argument("--open-package", action="append", default=[], help="Add a workspace library to the external API roots")
    parser.add_argument("--json", action="store_true", help="Print all findings and their callers as JSON")
    args = parser.parse_args()
    try:
        report = audit(args)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"dejasu: {error}", file=sys.stderr)
        return 1
    if args.json:
        print(json.dumps(report, indent=2))
    else:
        for entry in report["findings"]:
            caller = entry["calls"][0]
            print(
                f"{entry['file']}:{entry['line']}:{entry['column']}: {entry['function']} "
                f"parameter {entry['parameter']} = {entry['value']} "
                f"({len(entry['calls'])} call site(s), first at {caller['file']}:{caller['line']})"
            )
        builds = defaultdict(list)
        for build in report["coverage"]:
            key = build["manifest"], build["target"], build["profile"]
            builds[key].append(build["features"])
        for (manifest, target, profile), features in builds.items():
            print(f"Checked {manifest} on {target} with the {profile} profile and feature sets {', '.join(features)}")
        print(f"{len(report['findings'])} fixed parameters in {report['compiler_units']} compiler units")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
