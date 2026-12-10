use std::hint::black_box;

type Width = u32;
enum Mode { Fast, Slow }
#[cfg(feature = "wide")]
const WIDTH: Width = 16;
#[cfg(not(feature = "wide"))]
const WIDTH: Width = 8;

fn width(value: Width) { black_box(value); }
fn mode(value: Mode) { black_box(value); }
fn cfg_width(value: Width) { black_box(value); }
fn single(value: char) { black_box(value); }
fn single_mode(value: Mode) { black_box(value); }
fn one_string(value: &str) { black_box(value); }
fn two_strings(value: &str) { black_box(value); }
fn four_strings(value: &str) { black_box(value); }
fn three(value: Width) { black_box(value); }
fn four(value: char) { black_box(value); }
fn set_enabled(out: &mut bool, enabled: bool) { *out = enabled; }
fn unknown(value: Width) { black_box(value); }
fn branch(value: Width) { black_box(value); }
fn escaped(value: Width) { black_box(value); }
fn sink(value: Width) { black_box(value); }
fn forward(value: Width) { sink(value + 1); }

const fn const_only(value: Width) -> Width {
    value + 1
}

const CONST_VALUE: Width = const_only(3);
static STATIC_VALUE: Width = const_only(4);

struct CompileTime;

impl CompileTime {
    const fn inline_value(&self, value: Width) -> Width {
        value
    }
}

const fn mixed_context(value: Width) -> Width {
    value + 1
}

const MIXED_VALUE: Width = mixed_context(6);

const fn called_from_const_fn(value: Width) -> Width {
    value
}

const fn runtime_wrapper() -> Width {
    called_from_const_fn(7)
}

fn main() {
    width(8);
    width(16);
    mode(Mode::Fast);
    mode(Mode::Slow);
    cfg_width(WIDTH);
    single('x');
    single_mode(Mode::Fast);
    one_string("fixed");
    two_strings("first");
    two_strings("second");
    four_strings("first");
    four_strings("second");
    four_strings("third");
    four_strings("fourth");
    three(8);
    three(16);
    three(32);
    four('a');
    four('b');
    four('c');
    four('d');
    let mut enabled = false;
    set_enabled(&mut enabled, true);
    set_enabled(&mut enabled, false);
    unknown(8);
    unknown(16);
    unknown(32);
    unknown(black_box(8));
    branch(if black_box(true) { 8 } else { 16 });
    escaped(8);
    escaped(16);
    black_box(escaped)(black_box(8));
    forward(8);
    forward(16);
    black_box((CONST_VALUE, STATIC_VALUE, MIXED_VALUE));
    black_box(const { CompileTime.inline_value(8) });
    #[cfg(feature = "wide")]
    black_box(mixed_context(10));
    black_box(runtime_wrapper());
}
