use std::hint::black_box;
fn paired(width: u32, align: u32) { black_box((width, align)); }
fn independent(width: u32, align: u32) { black_box((width, align)); }
fn unknown(width: u32, align: u32) { black_box((width, align)); }
fn fixed(width: u32, align: u32) { black_box((width, align)); }
fn paired_strings(name: &str, prefix: &str) { black_box((name, prefix)); }
fn mixed(name: &str, width: u32) { black_box((name, width)); }
macro_rules! paired_calls {
    () => {{ paired(8, 8); paired(16, 16); }}
}
fn main() {
    paired_calls!();
    independent(8, 8);
    independent(16, 16);
    independent(8, 16);
    unknown(8, 8);
    unknown(16, 16);
    unknown(16, black_box(8));
    fixed(8, 8);
    fixed(16, 8);
    paired_strings("x", "first");
    paired_strings("y", "second");
    mixed("x", 8);
    mixed("y", 16);
}
