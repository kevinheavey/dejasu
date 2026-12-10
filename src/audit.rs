use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::env::{self, consts::EXE_SUFFIX};
use std::ffi::OsString;
use std::fs::{self, File};
use std::hash::Hash;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use tempfile::Builder;

use crate::facts::Facts;
use crate::report::{Coverage, Report};
use crate::{Args, BuildProfile, FeatureProfile};

struct Compiler {
    rustc: PathBuf,
    cargo: PathBuf,
    driver: PathBuf,
    library_path: OsString,
    dyld_library_path: OsString,
    path: OsString,
}

impl Compiler {
    fn install(work: &Path) -> Result<Self> {
        let sysroot = Path::new(env!("DEJASU_SYSROOT"));
        let bin = sysroot.join("bin");
        let lib = sysroot.join("lib");
        let driver = work.join(format!("driver{EXE_SUFFIX}"));
        fs::write(&driver, include_bytes!(env!("DEJASU_DRIVER")))
            .context("write the bundled compiler wrapper")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&driver, fs::Permissions::from_mode(0o700))
                .context("make the compiler wrapper executable")?;
        }

        let compiler = Self {
            rustc: bin.join(format!("rustc{EXE_SUFFIX}")),
            cargo: bin.join(format!("cargo{EXE_SUFFIX}")),
            driver,
            library_path: prepend_paths("LD_LIBRARY_PATH", &[&lib])?,
            dyld_library_path: prepend_paths("DYLD_LIBRARY_PATH", &[&lib])?,
            path: prepend_paths("PATH", &[&bin, &lib])?,
        };
        let version = compiler
            .command(&compiler.rustc)
            .arg("--version")
            .output()
            .with_context(|| format!("run the compiler at {}", compiler.rustc.display()))?;
        ensure!(
            version.status.success(),
            "rustc --version failed with {}",
            version.status
        );
        let version = String::from_utf8(version.stdout).context("read the compiler version")?;
        ensure!(
            version.trim() == env!("DEJASU_RUSTC_VERSION"),
            "compiler version changed from {} to {}. Rebuild Dejasu with the current toolchain",
            env!("DEJASU_RUSTC_VERSION"),
            version.trim(),
        );
        Ok(compiler)
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .env("RUSTC", &self.rustc)
            .env("RUSTC_WORKSPACE_WRAPPER", "")
            .env("LD_LIBRARY_PATH", &self.library_path)
            .env("DYLD_LIBRARY_PATH", &self.dyld_library_path)
            .env("PATH", &self.path);
        command
    }
}

fn prepend_paths(variable: &str, paths: &[&Path]) -> Result<OsString> {
    let previous = env::var_os(variable).unwrap_or_default();
    env::join_paths(
        paths
            .iter()
            .map(|path| path.to_path_buf())
            .chain(env::split_paths(&previous).filter(|path| !path.as_os_str().is_empty())),
    )
    .with_context(|| format!("set {variable} for the compiler wrapper"))
}

#[derive(Deserialize)]
struct Metadata {
    workspace_members: HashSet<String>,
    packages: Vec<Package>,
    metadata: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    manifest_path: PathBuf,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
}

#[derive(Default, Deserialize)]
struct Config {
    #[serde(default, rename = "external-api")]
    external_api: BTreeSet<String>,
}

struct Workspace {
    members: BTreeMap<String, PathBuf>,
    external_api: BTreeSet<String>,
}

fn workspace(compiler: &Compiler, manifest: &Path, extra_roots: &[String]) -> Result<Workspace> {
    let output = compiler
        .command(&compiler.cargo)
        .env("RUSTC_WRAPPER", "")
        .current_dir(
            manifest
                .parent()
                .context("manifest has no parent directory")?,
        )
        .args([
            "metadata",
            "--no-deps",
            "--locked",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(manifest)
        .output()
        .with_context(|| format!("run cargo metadata for {}", manifest.display()))?;
    ensure!(
        output.status.success(),
        "cargo metadata for {} failed with {}\n{}",
        manifest.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim_end(),
    );
    let metadata: Metadata =
        serde_json::from_slice(&output.stdout).context("read Cargo metadata")?;
    let config = metadata
        .metadata
        .as_ref()
        .and_then(|value| value.get("dejasu"));
    let mut config = match config {
        Some(value) => {
            ensure!(
                value.is_object(),
                "{}: workspace.metadata.dejasu must be a table",
                manifest.display()
            );
            Config::deserialize(value).with_context(|| {
                format!(
                    "{}: workspace.metadata.dejasu.external-api must list library package names",
                    manifest.display()
                )
            })?
        }
        None => Config::default(),
    };
    let packages: BTreeMap<_, _> = metadata
        .packages
        .into_iter()
        .filter(|package| metadata.workspace_members.contains(&package.id))
        .map(|package| (package.name.clone(), package))
        .collect();
    config.external_api.extend(
        extra_roots
            .iter()
            .filter(|name| packages.contains_key(*name))
            .cloned(),
    );
    for name in &config.external_api {
        let has_library = packages.get(name).is_some_and(|package| {
            package.targets.iter().any(|target| {
                target
                    .kind
                    .iter()
                    .any(|kind| matches!(kind.as_str(), "lib" | "rlib" | "dylib"))
            })
        });
        ensure!(
            has_library,
            "{}: external API package {name:?} must be a workspace member with a Rust library target",
            manifest.display()
        );
    }
    let members = packages
        .into_iter()
        .map(|(name, package)| {
            let manifest = package.manifest_path.canonicalize()?;
            let directory = manifest
                .parent()
                .context("member manifest has no parent directory")?;
            Ok((name, directory.to_owned()))
        })
        .collect::<Result<_>>()?;
    Ok(Workspace {
        members,
        external_api: config.external_api,
    })
}

fn unique<T: Clone + Eq + Hash>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter(|item| seen.insert(item.clone()))
        .collect()
}

pub(crate) fn audit(args: &Args) -> Result<Report> {
    let manifests = std::iter::once(&args.manifest_path)
        .chain(&args.extra_manifest)
        .map(|path| {
            path.canonicalize()
                .with_context(|| format!("open Cargo manifest {}", path.display()))
        })
        .collect::<Result<Vec<_>>>()?;
    let manifests = unique(manifests);
    let root = manifests[0]
        .parent()
        .context("manifest has no parent directory")?;
    let targets = if args.target.is_empty() {
        vec![env!("DEJASU_HOST").to_owned()]
    } else {
        unique(args.target.clone())
    };
    let features = if args.feature_profile.is_empty() {
        vec![
            FeatureProfile::Default,
            FeatureProfile::All,
            FeatureProfile::NoDefault,
        ]
    } else {
        unique(args.feature_profile.clone())
    };
    let profiles = if args.build_profile.is_empty() {
        vec![BuildProfile::Dev]
    } else {
        unique(args.build_profile.clone())
    };
    let (target_selection, target_flag) = if args.all_targets {
        ("all-targets", Some("--all-targets"))
    } else if args.tests {
        ("tests", Some("--tests"))
    } else {
        ("default", None)
    };

    let work = Builder::new()
        .prefix("dejasu-")
        .tempdir()
        .context("create the audit directory")?;
    let compiler = Compiler::install(work.path())?;
    let mut members = BTreeSet::new();
    let mut external_packages = BTreeSet::new();
    let mut external_paths = BTreeSet::new();
    for manifest in &manifests {
        let workspace = workspace(&compiler, manifest, &args.open_package)?;
        for name in &workspace.external_api {
            external_paths.insert(workspace.members[name].clone());
        }
        members.extend(workspace.members.into_values());
        external_packages.extend(workspace.external_api);
    }
    let missing: BTreeSet<_> = args
        .open_package
        .iter()
        .filter(|name| !external_packages.contains(*name))
        .map(String::as_str)
        .collect();
    ensure!(
        missing.is_empty(),
        "--open-package names packages outside the selected workspaces: {}",
        missing.into_iter().collect::<Vec<_>>().join(", ")
    );
    let mut list = BufWriter::new(File::create(work.path().join("members"))?);
    for member in members {
        writeln!(
            list,
            "{}\t{}",
            u8::from(external_paths.contains(&member)),
            member
                .to_str()
                .context("workspace member path is not UTF-8")?
        )?;
    }
    list.flush()?;

    let mut coverage = Vec::new();
    let target_dir = work.path().join("target");
    for manifest in &manifests {
        for target in &targets {
            for profile in &profiles {
                for feature_profile in &features {
                    let profile = profile.name();
                    let features = feature_profile.name();
                    let mut command = compiler.command(&compiler.cargo);
                    command
                        .current_dir(
                            manifest
                                .parent()
                                .context("manifest has no parent directory")?,
                        )
                        .env("RUSTC_WRAPPER", &compiler.driver)
                        .env("CARGO_INCREMENTAL", "0")
                        .env("CARGO_BUILD_BUILD_DIR", &target_dir)
                        .env("DEJASU_ROOT", root)
                        .env("DEJASU_FACTS", work.path())
                        .args([
                            "check",
                            "--workspace",
                            "--locked",
                            "--quiet",
                            "--manifest-path",
                        ])
                        .arg(manifest)
                        .arg("--target-dir")
                        .arg(&target_dir)
                        .args(["--target", target, "--profile", profile])
                        .args(feature_profile.cargo_flag())
                        .args(target_flag)
                        .args(args.offline.then_some("--offline"));
                    eprintln!(
                        "Checking {} on {target} ({profile}, {features} features, target selection {target_selection})",
                        manifest.display()
                    );
                    let status = command
                        .status()
                        .with_context(|| format!("run cargo check for {}", manifest.display()))?;
                    ensure!(
                        status.success(),
                        "cargo check for {} failed with {status}",
                        manifest.display()
                    );
                    coverage.push(Coverage {
                        manifest: manifest.clone(),
                        target: target.clone(),
                        features,
                        profile,
                        target_selection,
                    });
                }
            }
        }
    }
    let facts = Facts::read(work.path())?.findings()?;
    Ok(Report {
        coverage,
        external_api: external_packages,
        compiler_units: facts.compiler_units,
        findings: facts.findings,
        correlated_parameters: facts.correlated_parameters,
        always_unwrapped_returns: facts.always_unwrapped_returns,
        always_successful_returns: facts.always_successful_returns,
    })
}
