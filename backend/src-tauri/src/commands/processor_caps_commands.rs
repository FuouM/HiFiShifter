// Command wrappers split out of the `commands.rs` facade; logic stays in
// commands/processor_caps.rs.
use super::*;

#[tauri::command(rename_all = "camelCase")]
pub fn get_processor_params(algo: String) -> Vec<processor_caps::ParamDescriptorDto> {
    common::guarded("get_processor_params", || {
        processor_caps::get_processor_params(algo)
    })
}
