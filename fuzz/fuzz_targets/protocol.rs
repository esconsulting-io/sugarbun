#![no_main]
use libfuzzer_sys::fuzz_target;
use sugarbun::protocol::{ParentMsg, WorkerMsg, encode, read_frame};
fuzz_target!(|data: &[u8]| {
    if data.len() > 65536 {
        return;
    }
    // Small cap prevents attacker-controlled declared lengths allocating gigabytes.
    if let Ok(Some((header, body))) = read_frame::<_, WorkerMsg>(&mut &data[..], 65536) {
        let bytes = encode(&header, &body);
        let (_, back) = read_frame::<_, WorkerMsg>(&mut &bytes[..], 65536)
            .unwrap()
            .unwrap();
        assert_eq!(body, back);
    }
    let _ = read_frame::<_, ParentMsg>(&mut &data[..], 65536);
});
