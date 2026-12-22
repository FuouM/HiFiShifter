// Command wrappers split out of the `commands.rs` facade; logic stays in
// commands/processor_caps.rs.
use super::*;

command! {
    pub fn get_processor_params(algo: String) -> Vec<processor_caps::ParamDescriptorDto> {
        processor_caps::get_processor_params(algo)
    }
}
