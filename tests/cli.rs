use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::{Builder, TempDir};

fn copy_tree(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        // Cargo excludes nested packages when packaging Dejasu. Activate
        // the fixture manifest once it has been copied outside the checkout.
        let target = if name == "Cargo.toml.in" {
            destination.join("Cargo.toml")
        } else {
            destination.join(name)
        };
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn stdout(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn fixture(name: &str) -> TempDir {
    let directory = Builder::new().prefix("dejasu-fixture-").tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    copy_tree(&source, directory.path());
    stdout(
        Command::new(env!("CARGO"))
            .current_dir(directory.path())
            .args(["generate-lockfile", "--offline"])
            .output()
            .unwrap(),
    );
    directory
}

fn run(directory: &TempDir, args: &[&str]) -> String {
    stdout(
        Command::new(env!("CARGO_BIN_EXE_dejasu"))
            .current_dir(directory.path())
            .arg("--offline")
            .args(args)
            .output()
            .unwrap(),
    )
}

fn audit(directory: &TempDir, args: &[&str]) -> Value {
    let command = [vec!["--json"], args.to_vec()].concat();
    serde_json::from_str(&run(directory, &command)).unwrap()
}

fn array(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn columns(value: &Value) -> BTreeSet<&str> {
    value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect()
}

fn argument(row: &Value) -> &Value {
    row.get("value").or_else(|| row.get("values")).unwrap()
}

fn parameters<'a>(report: &'a Value, package: Option<&str>) -> BTreeMap<(&'a str, &'a str), Value> {
    array(&report["findings"])
        .iter()
        .filter(|row| package.is_none_or(|package| row["package"] == package))
        .map(|row| {
            let mut function = text(&row["function"]);
            if package.is_some() {
                function = function.rsplit("::").next().unwrap();
            }
            ((function, text(&row["parameter"])), argument(row).clone())
        })
        .collect()
}

fn features(report: &Value) -> BTreeSet<&str> {
    array(&report["coverage"])
        .iter()
        .map(|build| text(&build["features"]))
        .collect()
}

#[test]
fn reports_multiple_values_for_const_generic_types_when_every_call_is_proven() {
    let directory = fixture("candidates");
    let report = audit(&directory, &[]);
    let rows: BTreeMap<_, _> = array(&report["findings"])
        .iter()
        .map(|row| (text(&row["function"]), row))
        .collect();
    assert_eq!(
        rows.iter()
            .map(|(&name, row)| (name, row["const_generic_eligible"].as_bool().unwrap()))
            .collect::<BTreeMap<_, _>>(),
        BTreeMap::from([
            ("width", true),
            ("cfg_width", true),
            ("single", true),
            ("single_mode", false),
            ("one_string", false),
            ("three", true),
            ("four", true),
            ("set_enabled", true),
            ("forward", true),
            ("mixed_context", true),
            ("called_from_const_fn", true),
        ]),
    );
    assert_eq!(rows["width"]["values"], json!(["16 (u32)", "8 (u32)"]));
    assert_eq!(
        rows["three"]["values"],
        json!(["16 (u32)", "32 (u32)", "8 (u32)"])
    );
    assert_eq!(
        rows["four"]["values"],
        json!(["'a' (char)", "'b' (char)", "'c' (char)", "'d' (char)"])
    );
    assert_eq!(
        rows["set_enabled"]["values"],
        json!(["false (bool)", "true (bool)"])
    );
    assert_eq!(rows["single"]["value"], "'x' (char)");
    assert_eq!(rows["single_mode"]["value"], "Mode::Fast");
    assert_eq!(rows["one_string"]["value"], "\"fixed\" (&str)");
    assert_eq!(
        rows["mixed_context"]["values"],
        json!(["10 (u32)", "6 (u32)"])
    );
    assert_eq!(rows["called_from_const_fn"]["value"], "7 (u32)");
    let cfg_calls = array(&rows["cfg_width"]["calls"]);
    assert_eq!(
        cfg_calls
            .iter()
            .map(|call| text(&call["value"]))
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["8 (u32)", "16 (u32)"])
    );
    assert!(
        cfg_calls
            .iter()
            .all(|call| call["line"] == cfg_calls[0]["line"])
    );
    assert!(
        cfg_calls
            .iter()
            .all(|call| columns(call) == BTreeSet::from(["file", "line", "column", "value"]))
    );
    assert!(
        array(&rows["single"]["calls"])
            .iter()
            .all(|call| columns(call) == BTreeSet::from(["file", "line", "column"]))
    );
    assert_eq!(
        features(&report),
        BTreeSet::from(["default", "all", "no-default"])
    );

    let text_report = run(&directory, &[]);
    let cfg_line = text_report
        .lines()
        .find(|line| line.contains("cfg_width parameter value in {16 (u32), 8 (u32)}"))
        .unwrap();
    assert!(cfg_line.contains("const-generic type"));
    assert!(!text_report.contains(" in builds "));
    assert!(text_report.contains("three parameter value in {16 (u32), 32 (u32), 8 (u32)}"));
    assert!(text_report.contains("4 single-value and 7 multi-value parameters"));
}

#[test]
fn selects_test_and_example_targets_like_cargo() {
    let directory = fixture("selection");
    for (flag, selection, expected) in [
        (None, "default", &["ordinary"][..]),
        (
            Some("--tests"),
            "tests",
            &["ordinary", "integration", "tests::unit"][..],
        ),
        (
            Some("--all-targets"),
            "all-targets",
            &["ordinary", "integration", "tests::unit", "example"][..],
        ),
    ] {
        let mut args = vec!["--feature-profile", "default"];
        args.extend(flag);
        let report = audit(&directory, &args);
        let functions = array(&report["findings"])
            .iter()
            .map(|row| text(&row["function"]))
            .collect::<BTreeSet<_>>();
        assert_eq!(functions, expected.iter().copied().collect());
        assert_eq!(report["coverage"][0]["target_selection"], selection);
    }
}

#[test]
fn correlates_proven_arguments_from_the_same_call() {
    let directory = fixture("correlations");
    let args = ["--feature-profile", "default"];
    let report = audit(&directory, &args);
    assert_eq!(
        parameters(&report, None).get(&("mixed", "width")),
        Some(&json!(["16 (u32)", "8 (u32)"]))
    );
    let pairs = array(&report["correlated_parameters"]);
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0]["function"], "paired");
    assert_eq!(pairs[0]["parameters"], json!(["width", "align"]));
    let expected = json!([["16 (u32)", "16 (u32)"], ["8 (u32)", "8 (u32)"]]);
    assert_eq!(pairs[0]["values"], expected);
    let calls = array(&pairs[0]["calls"]);
    assert_eq!(
        Value::Array(calls.iter().map(|call| call["values"].clone()).collect()),
        expected
    );
    assert!(
        calls
            .iter()
            .all(|call| columns(call) == BTreeSet::from(["file", "line", "column", "values"]))
    );
    assert!(run(&directory, &args).contains("paired parameters (width, align) vary together"));
}

#[test]
fn resolves_calls_and_combines_builds() {
    let directory = fixture("workspace");
    let report = audit(&directory, &["--all-targets"]);
    assert_eq!(
        features(&report),
        BTreeSet::from(["default", "all", "no-default"])
    );
    assert_eq!(report["external_api"], json!(["app"]));
    for key in ["always_unwrapped_returns", "always_successful_returns"] {
        assert!(
            !array(&report[key])
                .iter()
                .any(|row| row["function"] == "returned")
        );
        assert!(
            array(&report[key])
                .iter()
                .any(|row| { row["package"] == "api" && row["function"] == "checked_width" })
        );
    }
    assert_eq!(
        parameters(&report, Some("api")),
        BTreeMap::from([
            (("layout", "width"), json!("8 (usize)")),
            (("consume", "width"), json!("8 (usize)")),
            (("offset", "width"), json!("7 (usize)")),
            (("consume_offset", "width"), json!("8 (usize)")),
            (("varies", "flag"), json!(["false (bool)", "true (bool)"])),
            (
                ("test_varies", "flag"),
                json!(["false (bool)", "true (bool)"])
            ),
            (
                ("no_default_varies", "flag"),
                json!(["false (bool)", "true (bool)"])
            ),
            (("recurse", "enabled"), json!("true (bool)")),
            (("parse", "trim"), json!("false (bool)")),
            (("macro_only", "flag"), json!("false (bool)")),
            (
                ("guarded_encoding", "encoding"),
                json!("api::Encoding::Packed")
            ),
        ])
    );
    assert_eq!(
        parameters(&report, Some("app")),
        BTreeMap::from([
            (("parse", "trim"), json!("true (bool)")),
            (("binary_only", "flag"), json!("true (bool)")),
            (("facade_helper", "flag"), json!("false (bool)")),
        ])
    );
}

#[test]
fn reports_caller_unwrapping_and_proven_return_variants_independently() {
    let directory = fixture("returns");
    let report = audit(&directory, &[]);
    let unwrapped = array(&report["always_unwrapped_returns"]);
    assert_eq!(
        unwrapped
            .iter()
            .map(|row| (
                text(&row["function"]),
                text(&row["return_type"]),
                array(&row["calls"]).len()
            ))
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([
            ("feature_return", "Option", 1),
            ("forwarded", "Result", 1),
            ("maybe_option", "Option", 2),
            ("maybe_result", "Result", 1),
        ]),
    );
    let successful = array(&report["always_successful_returns"]);
    assert_eq!(
        successful
            .iter()
            .map(|row| (
                text(&row["function"]),
                text(&row["return_type"]),
                text(&row["variant"])
            ))
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([
            ("carried", "Option", "Some"),
            ("computed_payload", "Result", "Ok"),
            ("forwarded", "Result", "Ok"),
        ]),
    );
    let output = run(&directory, &["--feature-profile", "default"]);
    assert!(
        output
            .contains("maybe_result returns Result that every observed caller unwraps or expects")
    );
    assert!(output.contains("forwarded always returns Ok on normal return paths"));
    assert!(
        output.contains("feature_use returns Option that every observed caller unwraps or expects")
    );
    assert!(output.contains("feature_return always returns Some on normal return paths"));
}

#[test]
fn proves_values_only_within_guarded_paths() {
    let directory = fixture("guards");
    let report = audit(&directory, &["--feature-profile", "default"]);
    assert_eq!(
        parameters(&report, None),
        BTreeMap::from([
            (("equality", "value"), json!("8 (i32)")),
            (("otherwise", "value"), json!("-3 (i32)")),
            (("rhs", "value"), json!("8 (i32)")),
            (("matched", "value"), json!("-128 (i32)")),
            (("by_bool", "value"), json!("true (bool)")),
            (("enum_pattern", "value"), json!("Mode::Fast")),
            (("enum_matches", "value"), json!("Mode::Fast")),
            (("enum_field", "value"), json!("Mode::Fast")),
        ])
    );
}

#[test]
fn follows_early_exits_joins_bounds_and_integer_expressions() {
    let directory = fixture("values");
    let report = audit(
        &directory,
        &[
            "--feature-profile",
            "default",
            "--build-profile",
            "dev",
            "--build-profile",
            "release",
        ],
    );
    assert_eq!(
        parameters(&report, None),
        BTreeMap::from([
            (("after_exit", "value"), json!("8 (u32)")),
            (("after_let_else", "value"), json!("8 (u32)")),
            (("after_range_exit", "value"), json!("8 (u32)")),
            (("joins_if", "value"), json!("8 (u32)")),
            (("joins_match", "value"), json!("8 (u32)")),
            (("joins_guarded", "value"), json!("8 (u32)")),
            (("divergent_arm", "value"), json!("8 (u32)")),
            (("singleton", "value"), json!("8 (u32)")),
            (("nested_math", "value"), json!("10 (u32)")),
            (("casted", "value"), json!("65535 (u16)")),
        ])
    );
}

#[test]
fn inventory_facts_and_unknown_paths() {
    let directory = fixture("inventory");
    let report = audit(
        &directory,
        &[
            "--feature-profile",
            "default",
            "--build-profile",
            "dev",
            "--build-profile",
            "release",
        ],
    );
    let sightings: BTreeMap<_, _> = array(&report["findings"])
        .iter()
        .filter_map(|row| {
            text(&row["function"])
                .strip_prefix("sink_")
                .map(|name| (name, text(argument(row))))
        })
        .collect();
    assert_eq!(
        sightings,
        BTreeMap::from([
            ("assign", "8 (u32)"),
            ("equal_places", "8 (u32)"),
            ("disjunction", "8 (u32)"),
            ("excluded_variant", "Mode::Fast"),
            ("assertion", "8 (u32)"),
            ("inverse_add", "8 (u32)"),
            ("mask_and_bounds", "8 (u32)"),
            ("wide_mask", "8 (u32)"),
            ("mask_with_carry", "264 (u32)"),
            ("comparison", "true (bool)"),
            ("float", "f64::from_bits(0x3ff8000000000000)"),
            ("negative_zero", "f32::from_bits(0x80000000)"),
            ("nan_payload", "f32::from_bits(0x7fc00003)"),
            ("field", "8 (u32)"),
            ("destructure", "8 (u32)"),
            ("index", "8 (u32)"),
            ("borrow", "8 (u32)"),
            ("size", "8 (usize)"),
            ("length", "8 (usize)"),
            ("const_parameter", "8 (u32)"),
            ("inline_const", "8 (u32)"),
            ("const_function", "8 (u32)"),
            ("return_value", "8 (u32)"),
            ("through_call", "8 (u32)"),
            ("loop_exit", "8 (u32)"),
            ("labeled_exit", "8 (u32)"),
            ("direct_pointer", "8 (u32)"),
        ])
    );
}
