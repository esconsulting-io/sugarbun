#![no_main]
use libfuzzer_sys::fuzz_target;
use sugarbun::artifact::parse_sugar_for_fuzzing as parse_sugar;
static PARSER_REACHED: std::sync::Once = std::sync::Once::new();
fuzz_target!(|data: &[u8]| {
    PARSER_REACHED.call_once(|| {
        let seed = sugarbun::artifact::BundleArtifact::new("42".into(), None, vec![]);
        assert_eq!(
            parse_sugar(&seed.to_bytes(), "seed.sugar").unwrap().code,
            "42"
        );
    });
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
