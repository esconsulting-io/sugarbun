#![no_main]
use libfuzzer_sys::fuzz_target;
use sugarbun::artifact::parse_sugar;
fuzz_target!(|data: &[u8]| {
    if data.len() > 65536 {
        return;
    }
    if let Ok(artifact) = parse_sugar(data, "fuzz.sugar") {
        let bytes = artifact.to_bytes();
        let back = parse_sugar(&bytes, "roundtrip.sugar").unwrap();
        assert_eq!(back.code, artifact.code);
        assert_eq!(back.tools, artifact.tools);
        assert_eq!(back.to_bytes(), bytes);
    }
});
