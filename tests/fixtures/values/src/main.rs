#![allow(arithmetic_overflow)]
use std::{hint::black_box, ops::Add};

fn after_exit(value: u32) { black_box(value); }
fn after_let_else(value: u32) { black_box(value); }
fn after_range_exit(value: u32) { black_box(value); }
fn joins_if(value: u32) { black_box(value); }
fn joins_match(value: u32) { black_box(value); }
fn joins_guarded(value: u32) { black_box(value); }
fn divergent_arm(value: u32) { black_box(value); }
fn singleton(value: u32) { black_box(value); }
fn nested_math(value: u32) { black_box(value); }
fn casted(value: u16) { black_box(value); }
fn disagree(value: u32) { black_box(value); }
fn open_range(value: u32) { black_box(value); }
fn outside_scope(value: u32) { black_box(value); }
fn breaks_to_value(value: u32) { black_box(value); }
fn overflow(value: u8) { black_box(value); }
fn division_overflow(value: i8) { black_box(value); }
fn shift_overflow(value: u8) { black_box(value); }
fn custom_add(value: u32) { black_box(value); }

struct Number;
impl Add for Number {
    type Output = u32;
    fn add(self, _: Self) -> u32 { black_box(7) }
}

fn guarded_exit(n: u32) {
    if n != 8 { return; }
    after_exit(n);
}

fn guarded_let_else(n: u32) {
    let 8 = n else { return; };
    after_let_else(n);
}

fn guarded_range_exit(n: u32) {
    if n < 8 || n > 8 { return; }
    after_range_exit(n);
}

fn expressions(n: u32, flag: bool) {
    let joined = if flag { let inner = 1 + 7; inner } else { 8 };
    joins_if(joined);
    joins_match(match flag { true => 2 * 4, false => 8 });
    joins_guarded(if n == 8 { n } else { 8 });
    divergent_arm(if flag { return; } else { 2 * 4 });
    if 7 < n && n <= 8 { singleton(n); }
    nested_math(((3 + 2) << 1) & 14);
    casted(-1i8 as u16);
    disagree(if flag { 7 } else { 8 });
    if n > 7 && n <= 10 { open_range(n); }
    {
        if n != 8 { return; }
        if flag { return; }
    }
}

fn scoped(n: u32) {
    'scope: {
        if n != 8 { break 'scope; }
        black_box(n);
    }
    outside_scope(n);
}

fn escapes(flag: bool) {
    breaks_to_value('scope: {
        if flag { break 'scope 1; }
        8
    });
}

fn invalid_arithmetic() {
    overflow(255u8 + 1);
    division_overflow(-128i8 % -1);
    shift_overflow(1u8 << 8);
    custom_add(Number + Number);
}

fn main() {
    let n = black_box(7);
    let flag = black_box(false);
    guarded_exit(n);
    guarded_let_else(n);
    guarded_range_exit(n);
    scoped(n);
    escapes(flag);
    expressions(n, flag);
    if flag { invalid_arithmetic(); }
}
