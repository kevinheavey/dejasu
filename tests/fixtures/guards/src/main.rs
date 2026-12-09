use std::hint::black_box;

#[derive(Clone, Copy, PartialEq)]
enum Mode { Fast, Slow }
struct Options { output: (Mode, bool) }
enum Misleading { Fast, Slow }
impl PartialEq for Misleading {
    fn eq(&self, _: &Self) -> bool { true }
}

fn equality(value: i32) { black_box(value); }
fn otherwise(value: i32) { black_box(value); }
fn rhs(value: i32) -> bool { black_box(value) != 0 }
fn matched(value: i32) { black_box(value); }
fn by_bool(value: bool) { black_box(value); }
fn enum_pattern(value: Mode) { black_box(value); }
fn enum_matches(value: Mode) { black_box(value); }
fn enum_field(value: Mode) { black_box(value); }
fn either(value: i32) { black_box(value); }
fn after_guard(value: i32) { black_box(value); }
fn changed(value: i32) { black_box(value); }
fn custom(value: Misleading) { black_box(value); }
fn through_reference(value: Mode) { black_box(value); }
fn shadowed(value: i32) { black_box(value); }

fn guarded(n: i32, flag: bool, mode: Mode, opts: Options, borrowed: &Options, odd: Misleading) {
    const LIMIT: i32 = 2 * 4;
    if flag && n == LIMIT {
        let copy = n;
        equality(copy);
        by_bool(flag);
    }
    if n != -3 {} else { otherwise(n); }
    if n == 8 && rhs(n) {}
    match n { -128 => matched(n), _ => {} }
    if let Mode::Fast = mode { enum_pattern(mode); }
    if matches!(mode, Mode::Fast) { enum_matches(mode); }
    if opts.output.1 && opts.output.0 == Mode::Fast { enum_field(opts.output.0); }
    if n == 8 || flag { either(n); }
    if n == 8 { after_guard(n); }
    after_guard(n);
    let mut mutable = n;
    if mutable == 8 { mutable += 1; changed(mutable); }
    if odd == Misleading::Fast { custom(odd); }
    if borrowed.output.0 == Mode::Fast { through_reference(borrowed.output.0); }
    if n == 8 { let n = black_box(3); shadowed(n); }
}

fn main() {
    guarded(black_box(7), black_box(false), black_box(Mode::Slow),
        Options { output: black_box((Mode::Slow, false)) },
        &Options { output: black_box((Mode::Slow, false)) }, black_box(Misleading::Slow));
}
