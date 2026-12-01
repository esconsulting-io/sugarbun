#![no_main]
use libfuzzer_sys::fuzz_target;
use sugarbun::toolkit::inspect_source_for_fuzzing as inspect_source;
static PARSER_REACHED: std::sync::Once = std::sync::Once::new();
fuzz_target!(|data: &str| {
    PARSER_REACHED.call_once(|| {
        let seed = inspect_source("export function probe(n: number) { return n; }", "seed.ts");
        assert!(
            !seed.has_errors(),
            "toolkit parser unavailable: {:?}",
            seed.diagnostics
        );
        assert_eq!(seed.tools.len(), 1);
        assert_eq!(seed.tools[0].export_name, "probe");
        assert_eq!(
            seed.tools[0].args_schema["properties"]["n"]["type"],
            "number"
        );
    });
    if data.len() > 16384 {
        return;
    }
    let inspection = inspect_source(data, "fuzz.ts");
    for tool in inspection.tools {
        assert!(!tool.export_name.is_empty());
    }
});
