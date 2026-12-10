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
    api::offset(7);
    let step = std::env::args().len();
    std::hint::black_box(api::checked_width(step).unwrap());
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
    let encoding = std::hint::black_box(api::Encoding::Plain);
    if encoding == api::Encoding::Packed { api::guarded_encoding(encoding); }
    api::guarded_encoding(api::Encoding::Packed);
    report!();
}

#[test]
fn test_varies() { api::test_varies(false); }
