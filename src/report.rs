use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::PathBuf;
use std::rc::Rc;

use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub(crate) struct Site {
    pub(crate) file: String,
    pub(crate) line: u32,
    pub(crate) column: u32,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub(crate) struct Function {
    pub(crate) package: String,
    #[serde(flatten)]
    pub(crate) site: Site,
    pub(crate) function: String,
}

// Call and value fields serialize alongside the source location.
#[derive(PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) struct ValuedCall {
    #[serde(flatten)]
    pub(crate) site: Site,
    pub(crate) value: Rc<str>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) struct PairedCall {
    #[serde(flatten)]
    pub(crate) site: Site,
    pub(crate) values: [Rc<str>; 2],
}

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum Observations {
    Single {
        value: Rc<str>,
        calls: Vec<Site>,
    },
    Multiple {
        values: Vec<Rc<str>>,
        calls: Vec<ValuedCall>,
    },
}

#[derive(Serialize)]
pub(crate) struct Finding {
    #[serde(flatten)]
    pub(crate) function: Function,
    pub(crate) parameter: String,
    pub(crate) const_generic_eligible: bool,
    #[serde(flatten)]
    pub(crate) observations: Observations,
}

#[derive(Serialize)]
pub(crate) struct Correlation {
    #[serde(flatten)]
    pub(crate) function: Function,
    pub(crate) parameters: [String; 2],
    pub(crate) values: [[Rc<str>; 2]; 2],
    pub(crate) calls: Vec<PairedCall>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) enum ReturnKind {
    Option,
    Result,
}

impl ReturnKind {
    fn name(self) -> &'static str {
        match self {
            Self::Option => "Option",
            Self::Result => "Result",
        }
    }

    pub(crate) fn success_variant(self) -> &'static str {
        match self {
            Self::Option => "Some",
            Self::Result => "Ok",
        }
    }
}

#[derive(Serialize)]
pub(crate) struct UnwrappedReturn {
    #[serde(flatten)]
    pub(crate) function: Function,
    pub(crate) return_type: ReturnKind,
    pub(crate) calls: Vec<Site>,
}

#[derive(Serialize)]
pub(crate) struct SuccessfulReturn {
    #[serde(flatten)]
    pub(crate) function: Function,
    pub(crate) return_type: ReturnKind,
    pub(crate) variant: &'static str,
}

#[derive(Serialize)]
pub(crate) struct Coverage {
    pub(crate) manifest: PathBuf,
    pub(crate) target: String,
    pub(crate) features: &'static str,
    pub(crate) profile: &'static str,
    pub(crate) target_selection: &'static str,
}

#[derive(Serialize)]
pub(crate) struct Report {
    pub(crate) coverage: Vec<Coverage>,
    pub(crate) external_api: BTreeSet<String>,
    pub(crate) compiler_units: usize,
    pub(crate) findings: Vec<Finding>,
    pub(crate) correlated_parameters: Vec<Correlation>,
    pub(crate) always_unwrapped_returns: Vec<UnwrappedReturn>,
    pub(crate) always_successful_returns: Vec<SuccessfulReturn>,
}

impl Report {
    pub(crate) fn write_text(&self, out: &mut impl Write) -> io::Result<()> {
        let mut fixed_count = 0;
        for entry in &self.findings {
            let (argument, count, first) = match &entry.observations {
                Observations::Single { value, calls } => {
                    fixed_count += 1;
                    (format!("= {value}"), calls.len(), &calls[0])
                }
                Observations::Multiple { values, calls } => {
                    let count = calls
                        .iter()
                        .map(|call| &call.site)
                        .collect::<BTreeSet<_>>()
                        .len();
                    (
                        format!("in {{{}}}", values.join(", ")),
                        count,
                        &calls[0].site,
                    )
                }
            };
            let function = &entry.function;
            let site = &function.site;
            let eligibility = if entry.const_generic_eligible {
                ", const-generic type"
            } else {
                ""
            };
            writeln!(
                out,
                "{}:{}:{}: {} parameter {} {argument} ({count} call site(s), first at {}:{}{eligibility})",
                site.file,
                site.line,
                site.column,
                function.function,
                entry.parameter,
                first.file,
                first.line
            )?;
        }
        for entry in &self.correlated_parameters {
            let function = &entry.function;
            let site = &function.site;
            let [left, right] = &entry.parameters;
            let [[first_left, first_right], [second_left, second_right]] = &entry.values;
            writeln!(
                out,
                "{}:{}:{}: {} parameters ({left}, {right}) vary together as ({first_left}, {first_right}) or ({second_left}, {second_right})",
                site.file, site.line, site.column, function.function
            )?;
        }
        for entry in &self.always_unwrapped_returns {
            let function = &entry.function;
            let site = &function.site;
            let first = &entry.calls[0];
            writeln!(
                out,
                "{}:{}:{}: {} returns {} that every observed caller unwraps or expects ({} call site(s), first at {}:{})",
                site.file,
                site.line,
                site.column,
                function.function,
                entry.return_type.name(),
                entry.calls.len(),
                first.file,
                first.line,
            )?;
        }
        for entry in &self.always_successful_returns {
            let function = &entry.function;
            let site = &function.site;
            writeln!(
                out,
                "{}:{}:{}: {} always returns {} on normal return paths",
                site.file, site.line, site.column, function.function, entry.variant,
            )?;
        }
        for builds in self.coverage.chunk_by(|a, b| {
            a.manifest == b.manifest
                && a.target == b.target
                && a.profile == b.profile
                && a.target_selection == b.target_selection
        }) {
            let first = &builds[0];
            let features = builds
                .iter()
                .map(|build| build.features)
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(
                out,
                "Checked {} on {} ({}, feature sets {features}, target selection {})",
                first.manifest.display(),
                first.target,
                first.profile,
                first.target_selection
            )?;
        }
        let multiple_count = self.findings.len() - fixed_count;
        writeln!(
            out,
            "{fixed_count} single-value and {multiple_count} multi-value parameters in {} compiler units",
            self.compiler_units
        )?;
        if !self.correlated_parameters.is_empty() {
            writeln!(
                out,
                "{} correlated parameter pairs",
                self.correlated_parameters.len()
            )?;
        }
        Ok(())
    }
}
