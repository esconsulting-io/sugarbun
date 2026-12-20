//! Blob text uses UTF-8 decoding, including one leading BOM removal.

mod common;
use common::*;

fn value(body: &str) -> serde_json::Value {
    let t = Tool::new();
    t.file("blob.ts", body);
    t.run(&["run", "blob.ts"]).json()
}

#[test]
fn bom_prefixed_blob_and_file_text_can_be_parsed_as_json() {
    let v = value(
        r#"export default async () => {
  const bytes = new Uint8Array([239, 187, 191, ...new TextEncoder().encode('{"ok":true}')]);
  const out = [];
  for (const blob of [new Blob([bytes]), new File([bytes], "data.json")]) {
    let parsed;
    try {parsed = JSON.parse(await blob.text());} catch (e) {parsed = e.name;}
    out.push([await blob.text(), parsed]);
  }
  return out;
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!([["{\"ok\":true}", {"ok":true}], ["{\"ok\":true}", {"ok":true}]])
    );
}

#[test]
fn text_removes_only_one_complete_leading_bom() {
    let v = value(
        r#"export default async () => {
  const fixtures = [[], [97], [239,187,191], [239,187,191,239,187,191,97], [97,239,187,191], [239], [239,187], [239,187,97], [239,187,191,255]];
  const out = [];
  for (const bytes of fixtures) out.push(await new Blob([new Uint8Array(bytes)]).text());
  return out;
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!([
            "",
            "a",
            "",
            "\u{feff}a",
            "a\u{feff}",
            "\u{fffd}",
            "\u{fffd}",
            "\u{fffd}a",
            "\u{fffd}"
        ])
    );
}

#[test]
fn repeated_text_reads_preserve_bytes_arraybuffers_and_slices() {
    let v = value(
        r#"export default async () => {
  const original = [239,187,191,99,97,102,195,169];
  const blob = new Blob([new Uint8Array(original)]);
  const first = await blob.text();
  const second = await blob.text();
  const bytes = Array.from(await blob.bytes());
  const buffer = Array.from(new Uint8Array(await blob.arrayBuffer()));
  const stream = await new Response(blob.stream()).bytes();
  const slice = blob.slice(0);
  return [first, second, blob.size, bytes, buffer, Array.from(stream), await slice.text(), slice.size];
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!([
            "café",
            "café",
            8,
            [239, 187, 191, 99, 97, 102, 195, 169],
            [239, 187, 191, 99, 97, 102, 195, 169],
            [239, 187, 191, 99, 97, 102, 195, 169],
            "café",
            8
        ])
    );
}

#[test]
fn text_uses_utf8_even_when_the_blob_type_names_another_encoding() {
    let v = value(
        r#"export default async () => {
  const blob = new Blob([new Uint8Array([239,187,191,99,97,102,195,169])], {type: "text/plain;charset=windows-1252"});
  const plain = new Blob(["hello café"]);
  return [await blob.text(), blob.type, await plain.text()];
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!(["café", "text/plain;charset=windows-1252", "hello café"])
    );
}
