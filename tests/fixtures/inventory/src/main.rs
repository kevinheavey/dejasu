#![allow(unused_variables, dead_code)]
use std::hint::black_box;
#[derive(Clone, Copy)] enum Mode { Fast, Slow }
struct Settings { width: u32 }
const NAN_WITH_PAYLOAD: f32 = f32::from_bits(0x7fc00003);
const fn width() -> u32 { 8 }
fn eight() -> u32 { black_box(0); 8 }
trait DefaultValue { fn value(&self) -> u32 { 8 } }
struct Overridden(u32);
impl DefaultValue for Overridden { fn value(&self) -> u32 { self.0 } }

fn sink_assign(value: u32) { black_box(value); }
fn run_assign(input: u32, other: u32, flag: bool, mode: Mode) { let mut n = input; if n != 8 { n = 8; } sink_assign(n); }

fn sink_equal_places(value: u32) { black_box(value); }
fn run_equal_places(input: u32, other: u32, flag: bool, mode: Mode) { if input == other && other == 8 { sink_equal_places(input); } }

fn sink_disjunction(value: u32) { black_box(value); }
fn run_disjunction(input: u32, other: u32, flag: bool, mode: Mode) { if (input == 8 && flag) || (input == 8 && !flag) { sink_disjunction(input); } }

fn sink_excluded_variant(value: Mode) { black_box(value); }
fn run_excluded_variant(input: u32, other: u32, flag: bool, mode: Mode) { if !matches!(mode, Mode::Slow) { sink_excluded_variant(mode); } }

fn sink_assertion(value: u32) { black_box(value); }
fn run_assertion(input: u32, other: u32, flag: bool, mode: Mode) { assert_eq!(input, 8); sink_assertion(input); }

fn sink_inverse_add(value: u32) { black_box(value); }
fn run_inverse_add(input: u32, other: u32, flag: bool, mode: Mode) { if input + 1 == 9 { sink_inverse_add(input); } }

fn sink_mask_and_bounds(value: u32) { black_box(value); }
fn run_mask_and_bounds(input: u32, other: u32, flag: bool, mode: Mode) { if input < 16 && input & 15 == 8 { sink_mask_and_bounds(input); } }

fn sink_wide_mask(value: u32) { black_box(value); }
fn run_wide_mask(input: u32, other: u32, flag: bool, mode: Mode) { if input < 256 && input & 255 == 8 { sink_wide_mask(input); } }

fn sink_mask_with_carry(value: u32) { black_box(value); }
fn run_mask_with_carry(input: u32, other: u32, flag: bool, mode: Mode) { if input >= 200 && input < 300 && input & 255 == 8 { sink_mask_with_carry(input); } }

fn sink_comparison(value: bool) { black_box(value); }
fn run_comparison(input: u32, other: u32, flag: bool, mode: Mode) { sink_comparison((3 < 4) && !false); }

fn sink_float(value: f64) { black_box(value); }
fn run_float(input: u32, other: u32, flag: bool, mode: Mode) { sink_float(1.5); }

fn sink_negative_zero(value: f32) { black_box(value); }
fn run_negative_zero(input: u32, other: u32, flag: bool, mode: Mode) { sink_negative_zero(if flag { -0.0 } else { -0.0 }); }

fn sink_nan_payload(value: f32) { black_box(value); }
fn run_nan_payload(input: u32, other: u32, flag: bool, mode: Mode) { sink_nan_payload(NAN_WITH_PAYLOAD); }

fn sink_field(value: u32) { black_box(value); }
fn run_field(input: u32, other: u32, flag: bool, mode: Mode) { let settings = Settings { width: 8 }; sink_field(settings.width); }

fn sink_destructure(value: u32) { black_box(value); }
fn run_destructure(input: u32, other: u32, flag: bool, mode: Mode) { let (_, n) = (input, 8); sink_destructure(n); }

fn sink_index(value: u32) { black_box(value); }
fn run_index(input: u32, other: u32, flag: bool, mode: Mode) { sink_index([1, 8][1]); }

fn sink_borrow(value: u32) { black_box(value); }
fn run_borrow(input: u32, other: u32, flag: bool, mode: Mode) { let n = 8; let borrowed = &n; sink_borrow(*borrowed); }

fn sink_size(value: usize) { black_box(value); }
fn run_size(input: u32, other: u32, flag: bool, mode: Mode) { sink_size(std::mem::size_of::<u64>()); }

fn sink_length(value: usize) { black_box(value); }
fn run_length(input: u32, other: u32, flag: bool, mode: Mode) { sink_length([0u8; 8].len()); }

fn sink_const_parameter(value: u32) { black_box(value); }
fn run_const_parameter(input: u32, other: u32, flag: bool, mode: Mode) { fn wrapper<const N: u32>() { sink_const_parameter(N); } wrapper::<8>(); }

fn sink_inline_const(value: u32) { black_box(value); }
fn run_inline_const(input: u32, other: u32, flag: bool, mode: Mode) { sink_inline_const(const { 2 * 4 }); }

fn sink_const_function(value: u32) { black_box(value); }
fn run_const_function(input: u32, other: u32, flag: bool, mode: Mode) { sink_const_function(width()); }

fn sink_return_value(value: u32) { black_box(value); }
fn run_return_value(input: u32, other: u32, flag: bool, mode: Mode) { sink_return_value(eight()); }

fn sink_through_call(value: u32) { black_box(value); }
fn run_through_call(input: u32, other: u32, flag: bool, mode: Mode) { fn wrapper(n: u32) { sink_through_call(n + 1); } wrapper(7); }

fn sink_loop_exit(value: u32) { black_box(value); }
fn run_loop_exit(input: u32, other: u32, flag: bool, mode: Mode) { sink_loop_exit(loop { break 8; }); }

fn sink_labeled_exit(value: u32) { black_box(value); }
fn run_labeled_exit(input: u32, other: u32, flag: bool, mode: Mode) { sink_labeled_exit('skip: { if flag { break 'skip 8; } 8 }); }

fn sink_direct_pointer(value: u32) { black_box(value); }
fn run_direct_pointer(input: u32, other: u32, flag: bool, mode: Mode) { let p: fn(u32) = sink_direct_pointer; p(8); }

fn sink_variable_assignment(value: u32) { black_box(value); }
fn run_variable_assignment(input: u32, other: u32, flag: bool, mode: Mode) { let mut n = input; if flag { n = 8; } sink_variable_assignment(n); }

fn sink_different_exits(value: u32) { black_box(value); }
fn run_different_exits(input: u32, other: u32, flag: bool, mode: Mode) { sink_different_exits('skip: { if flag { break 'skip 7; } 8 }); }

fn sink_open_bound(value: u32) { black_box(value); }
fn run_open_bound(input: u32, other: u32, flag: bool, mode: Mode) { if input >= 7 && input <= 8 { sink_open_bound(input); } }

fn sink_repeating_bits(value: u32) { black_box(value); }
fn run_repeating_bits(input: u32, other: u32, flag: bool, mode: Mode) { if input < 512 && input & 255 == 8 { sink_repeating_bits(input); } }

fn sink_signed_zero(value: f32) { black_box(value); }
fn run_signed_zero(input: u32, other: u32, flag: bool, mode: Mode) { sink_signed_zero(if flag { -0.0 } else { 0.0 }); }

fn sink_different_nans(value: f32) { black_box(value); }
fn run_different_nans(input: u32, other: u32, flag: bool, mode: Mode) { sink_different_nans(if flag { NAN_WITH_PAYLOAD } else { f32::NAN }); }

fn sink_debug_contract(value: u32) { black_box(value); }
fn run_debug_contract(input: u32, other: u32, flag: bool, mode: Mode) { debug_assert_eq!(input, 8); sink_debug_contract(input); }

fn sink_reference_write(value: u32) { black_box(value); }
fn run_reference_write(input: u32, other: u32, flag: bool, mode: Mode) { let mut n = 8; let alias = &mut n; *alias = input; sink_reference_write(n); }

fn sink_raw_write(value: u32) { black_box(value); }
fn run_raw_write(input: u32, other: u32, flag: bool, mode: Mode) { let mut n = 8; let ptr = &raw mut n; unsafe { *ptr = input }; sink_raw_write(n); }

fn sink_escaped_pointer(value: u32) { black_box(value); }
fn run_escaped_pointer(input: u32, other: u32, flag: bool, mode: Mode) { let pointer: fn(u32) = sink_escaped_pointer; black_box(pointer)(input); sink_escaped_pointer(8); }

fn sink_varying_generic(value: u32) { black_box(value); }
fn run_varying_generic(input: u32, other: u32, flag: bool, mode: Mode) { fn wrapper<const N:u32>() { sink_varying_generic(N); } wrapper::<7>(); wrapper::<8>(); }

fn sink_varying_return(value: u32) { black_box(value); }
fn run_varying_return(input: u32, other: u32, flag: bool, mode: Mode) { sink_varying_return(if flag { eight() } else { input }); }

fn sink_trait_override(value: u32) { black_box(value); }
fn run_trait_override(input: u32, other: u32, flag: bool, mode: Mode) { sink_trait_override(Overridden(input).value()); }

fn main() {
    run_assign(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_equal_places(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_disjunction(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_excluded_variant(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_assertion(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_inverse_add(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_mask_and_bounds(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_wide_mask(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_mask_with_carry(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_comparison(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_float(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_negative_zero(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_nan_payload(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_field(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_destructure(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_index(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_borrow(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_size(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_length(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_const_parameter(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_inline_const(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_const_function(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_return_value(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_through_call(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_loop_exit(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_labeled_exit(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_direct_pointer(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_variable_assignment(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_different_exits(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_open_bound(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_repeating_bits(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_signed_zero(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_different_nans(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_debug_contract(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_reference_write(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_raw_write(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_escaped_pointer(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_varying_generic(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_varying_return(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
    run_trait_override(black_box(7), black_box(8), black_box(false), black_box(Mode::Fast));
}
