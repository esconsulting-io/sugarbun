#![no_main]
use libfuzzer_sys::fuzz_target;
use sugarbun::toolkit::inspect_source;
fuzz_target!(|data: &str| {
    if data.len() > 16384 {
        return;
    }
    let inspection = inspect_source(data, "fuzz.ts");
    for tool in inspection.tools {
        assert!(!tool.export_name.is_empty());
    }
});
