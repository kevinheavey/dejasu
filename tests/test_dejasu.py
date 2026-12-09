"""Exercise the audit with compiler-resolved calls in a small Cargo workspace."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
AUDIT = ROOT / "dejasu.py"


def write(root, name, text):
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


class CompilerAudit(unittest.TestCase):
    def test_resolves_calls_and_combines_builds(self):
        with tempfile.TemporaryDirectory(prefix="dejasu-fixture-") as directory:
            root = Path(directory)
            write(root, "Cargo.toml", """
[workspace]
resolver = "3"
members = ["app", "api"]

[workspace.metadata.dejasu]
external-api = ["app"]
""")
            write(root, "api/Cargo.toml", '[package]\nname = "api"\nversion = "0.1.0"\nedition = "2024"\n')
            write(root, "app/Cargo.toml", """
[package]
name = "app"
version = "0.1.0"
edition = "2024"

[features]
default = ["normal"]
normal = []
alt = []

[dependencies]
api = { path = "../api" }
""")
            write(root, "api/src/lib.rs", """
use std::hint::black_box;

pub const WIDTH: usize = 4 * 2;
pub fn layout(width: usize) { consume(width); }
pub fn consume(width: usize) { black_box(width); }
pub fn dynamic(flag: bool) { black_box(flag); }
pub fn by_pointer(flag: bool) { black_box(flag); }
pub fn varies(flag: bool) { black_box(flag); }
pub fn test_varies(flag: bool) { black_box(flag); }
pub fn no_default_varies(flag: bool) { black_box(flag); }
pub fn macro_only(flag: bool) { black_box(flag); }
pub fn forwarded(flag: bool) { black_box(flag); }
pub fn invoked_through_unused_wrapper(flag: bool) { forwarded_from_unused(flag); }
pub fn forwarded_from_unused(flag: bool) { black_box(flag); }
pub extern "C" fn ffi(flag: bool) { black_box(flag); }
pub fn reexported(flag: bool) { black_box(flag); }
pub fn feature_export(flag: bool) { black_box(flag); }
pub fn recurse(step: usize, enabled: bool) {
    if step > 0 { recurse(step - 1, enabled); }
    black_box(enabled);
}

pub struct Parser;
impl Parser {
    pub fn parse(&self, trim: bool) { black_box(trim); }
}
pub struct PublicType;
impl PublicType {
    pub fn method(&self, flag: bool) { black_box(flag); }
}
pub struct Returned;
impl Returned {
    pub fn returned_method(&self, flag: bool) { black_box(flag); }
}
pub struct FieldType;
impl FieldType {
    pub fn field_method(&self, flag: bool) { black_box(flag); }
}
pub struct OpaqueItem;
impl OpaqueItem {
    pub fn item_method(&self, flag: bool) { black_box(flag); }
}
pub struct TraitItem;
impl TraitItem {
    pub fn trait_item_method(&self, flag: bool) { black_box(flag); }
}
pub trait Trait {
    fn by_trait(&self, trim: bool);
}
impl Trait for Parser {
    fn by_trait(&self, trim: bool) { black_box(trim); }
}
""")
            write(root, "app/src/lib.rs", """
pub use api::{PublicType, reexported};
#[cfg(feature = "alt")]
pub use api::feature_export;

mod internal {
    pub fn facade_helper(flag: bool) { std::hint::black_box(flag); }
}
pub fn externally_reachable(flag: bool) {
    api::forwarded(flag);
    internal::facade_helper(false);
}
pub fn returned() -> Option<api::Returned> { Some(api::Returned) }
pub struct Wrapper { pub field: api::FieldType }
pub fn items() -> impl Iterator<Item = api::OpaqueItem> { std::iter::once(api::OpaqueItem) }
pub trait ProvidesItem { fn type_from_trait(&self) -> api::TraitItem; }
impl ProvidesItem for Wrapper {
    fn type_from_trait(&self) -> api::TraitItem { api::TraitItem }
}
""")
            write(root, "app/src/main.rs", """
use api::{layout as emit, Trait as _};
use app::ProvidesItem as _;

struct Other;
impl Other {
    fn parse(&self, trim: bool) { std::hint::black_box(trim); }
}
pub fn binary_only(flag: bool) { std::hint::black_box(flag); }

macro_rules! report {
    () => { api::macro_only(false) }
}

fn main() {
    let width = api::WIDTH;
    emit(width);
    emit(0x8);
    let step = std::env::args().len();
    api::recurse(step, true);
    api::dynamic(step > 0);
    api::dynamic(false);
    let pointer: fn(bool) = api::by_pointer;
    pointer(step > 0);
    api::by_pointer(true);
    api::varies(false);
    #[cfg(feature = "alt")]
    api::varies(true);
    api::test_varies(true);
    api::no_default_varies(true);
    #[cfg(not(feature = "normal"))]
    api::no_default_varies(false);
    api::Parser.parse(false);
    api::Parser.by_trait(true);
    Other.parse(true);
    app::externally_reachable(true);
    binary_only(true);
    api::ffi(false);
    api::reexported(false);
    api::feature_export(false);
    api::PublicType.method(false);
    app::returned().unwrap().returned_method(false);
    app::Wrapper { field: api::FieldType }.field.field_method(false);
    app::items().next().unwrap().item_method(false);
    app::Wrapper { field: api::FieldType }.type_from_trait().trait_item_method(false);
    report!();
}

#[test]
fn test_varies() { api::test_varies(false); }
""")
            cargo = subprocess.check_output(["rustup", "which", "cargo"], cwd=ROOT, text=True).strip()
            subprocess.run([cargo, "generate-lockfile", "--offline"], cwd=root, check=True)
            command = [sys.executable, str(AUDIT), "--offline", "--json"]
            report = json.loads(subprocess.check_output(command, text=True, cwd=root))
        self.assertEqual({row["features"] for row in report["coverage"]}, {"default", "all", "no-default"})
        self.assertEqual(report["external_api"], ["app"])
        api = {
            (row["function"].split("::")[-1], row["parameter"]): row["value"]
            for row in report["findings"]
            if row["package"] == "api"
        }
        self.assertEqual(api, {
            ("layout", "width"): "8 (usize)",
            ("consume", "width"): "8 (usize)",
            ("recurse", "enabled"): "true (bool)",
            ("parse", "trim"): "false (bool)",
            ("macro_only", "flag"): "false (bool)",
        })
        app = {
            (row["function"].split("::")[-1], row["parameter"]): row["value"]
            for row in report["findings"]
            if row["package"] == "app"
        }
        self.assertEqual(app, {
            ("parse", "trim"): "true (bool)",
            ("binary_only", "flag"): "true (bool)",
            ("facade_helper", "flag"): "false (bool)",
        })


if __name__ == "__main__":
    unittest.main()
