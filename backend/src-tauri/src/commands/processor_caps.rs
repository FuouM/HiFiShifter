//! Thin adapter for the original algorithm parameter-capability commands; DTO and descriptor
//! mapping come from the shared editor kernel.
pub use hifishifter_kernel::editor::capabilities::ParamDescriptorDto;
pub(super) fn get_processor_params(algo: String) -> Vec<ParamDescriptorDto> {
    hifishifter_kernel::editor::capabilities::get_processor_params(algo)
}
