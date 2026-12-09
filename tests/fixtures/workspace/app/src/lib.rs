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
