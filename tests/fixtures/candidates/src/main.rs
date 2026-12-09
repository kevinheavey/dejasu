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
fn three(value: Width) { black_box(value); }
fn unknown(value: Width) { black_box(value); }
fn branch(value: Width) { black_box(value); }
fn escaped(value: Width) { black_box(value); }
fn sink(value: Width) { black_box(value); }
fn forward(value: Width) { sink(value + 1); }

fn main() {
    width(8);
    width(16);
    mode(Mode::Fast);
    mode(Mode::Slow);
    cfg_width(WIDTH);
    single('x');
    single_mode(Mode::Fast);
    three(8);
    three(16);
    three(32);
    unknown(8);
    unknown(16);
    unknown(black_box(8));
    branch(if black_box(true) { 8 } else { 16 });
    escaped(8);
    escaped(16);
    black_box(escaped)(black_box(8));
    forward(8);
    forward(16);
}
