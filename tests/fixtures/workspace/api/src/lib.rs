use std::hint::black_box;

pub const WIDTH: usize = 4 * 2;
pub fn layout(width: usize) { consume(width); }
pub fn consume(width: usize) { black_box(width); }
pub fn offset(width: usize) { consume_offset(width + 1); }
pub fn consume_offset(width: usize) { black_box(width); }
pub fn dynamic(flag: bool) { black_box(flag); }
pub fn by_pointer(flag: bool) { black_box(flag); }
pub fn varies(flag: bool) { black_box(flag); }
pub fn test_varies(flag: bool) { black_box(flag); }
pub fn no_default_varies(flag: bool) { black_box(flag); }
pub fn checked_width(width: usize) -> Option<usize> { Some(width) }
pub fn macro_only(flag: bool) { black_box(flag); }
pub fn forwarded(flag: bool) { black_box(flag); }
pub fn invoked_through_unused_wrapper(flag: bool) { forwarded_from_unused(flag); }
pub fn forwarded_from_unused(flag: bool) { black_box(flag); }
pub extern "C" fn ffi(flag: bool) { black_box(flag); }
pub fn reexported(flag: bool) { black_box(flag); }
pub fn feature_export(flag: bool) { black_box(flag); }
#[derive(Clone, Copy, PartialEq)]
pub enum Encoding { Packed, Plain }
pub fn guarded_encoding(encoding: Encoding) { black_box(encoding); }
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
