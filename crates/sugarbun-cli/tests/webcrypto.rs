//! WebCrypto in the worker: no grant needed, Node's module still refused.

mod common;
use common::*;

fn run_tool(body: &str) -> serde_json::Value {
    let t = Tool::new();
    t.file("c.ts", body);
    t.run(&["run", "c.ts"]).json()
}

#[test]
fn getting_started_digest_example() {
    let v = run_tool(
        r#"export default async function () {
  const nonce = crypto.getRandomValues(new Uint8Array(16));
  const id = crypto.randomUUID();
  const digest = await crypto.subtle.digest("SHA-256", nonce);
  return { id, digestBytes: digest.byteLength };
}"#,
    );
    assert_eq!(v["digestBytes"], 32);
    let id = v["id"].as_str().unwrap();
    assert_eq!(id.len(), 36);
    assert_eq!(&id[14..15], "4");
}

#[test]
fn known_vectors() {
    let v = run_tool(
        r#"const hex = (b: ArrayBuffer) => Array.from(new Uint8Array(b), x => x.toString(16).padStart(2, "0")).join("");
export default async function () {
  const enc = new TextEncoder();
  const key = await crypto.subtle.importKey("raw", enc.encode("Jefe"), { name: "HMAC", hash: "SHA-256" }, false, ["sign", "verify"]);
  const mac = await crypto.subtle.sign("HMAC", key, enc.encode("what do ya want for nothing?"));
  return {
    sha256: hex(await crypto.subtle.digest("SHA-256", enc.encode("abc"))),
    sha384: hex(await crypto.subtle.digest({ name: "sha-384" }, new Uint8Array(0))).slice(0, 16),
    sha512: hex(await crypto.subtle.digest("SHA-512", enc.encode("abc").buffer)).slice(0, 16),
    hmac: hex(mac),
    verified: await crypto.subtle.verify("HMAC", key, mac, enc.encode("what do ya want for nothing?")),
    tampered: await crypto.subtle.verify("HMAC", key, mac, enc.encode("nope")),
  };
}"#,
    );
    assert_eq!(
        v["sha256"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(v["sha384"], "38b060a751ac9638");
    assert_eq!(v["sha512"], "ddaf35a193617aba");
    assert_eq!(
        v["hmac"],
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    assert_eq!(v["verified"], true);
    assert_eq!(v["tampered"], false);
}

#[test]
fn aes_gcm_and_ecdsa() {
    let v = run_tool(
        r#"export default async function () {
  const enc = new TextEncoder(), dec = new TextDecoder();
  const aes = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, true, ["encrypt", "decrypt"]);
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const ct = await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: enc.encode("aad") }, aes, enc.encode("secret"));
  const pt = dec.decode(await crypto.subtle.decrypt({ name: "AES-GCM", iv, additionalData: enc.encode("aad") }, aes, ct));
  let tamper = "";
  try { await crypto.subtle.decrypt({ name: "AES-GCM", iv }, aes, ct); } catch (e) { tamper = e.name; }
  const raw = new Uint8Array(await crypto.subtle.exportKey("raw", aes));
  const jwk = await crypto.subtle.exportKey("jwk", aes);

  const pair = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"]);
  const sig = await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, pair.privateKey, enc.encode("m"));
  const spki = await crypto.subtle.exportKey("spki", pair.publicKey);
  const pub2 = await crypto.subtle.importKey("spki", spki, { name: "ECDSA", namedCurve: "P-256" }, true, ["verify"]);
  const pjwk = await crypto.subtle.exportKey("jwk", pair.privateKey);
  const priv2 = await crypto.subtle.importKey("jwk", pjwk, { name: "ECDSA", namedCurve: "P-256" }, false, ["sign"]);
  const sig2 = await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-384" }, priv2, enc.encode("m"));
  const pkcs8 = await crypto.subtle.exportKey("pkcs8", pair.privateKey);
  let notExtractable = "";
  try { await crypto.subtle.exportKey("jwk", priv2); } catch (e) { notExtractable = e.name; }
  let wrongUsage = "";
  try { await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, pair.publicKey, enc.encode("m")); } catch (e) { wrongUsage = e.name; }
  return {
    pt, tamper, rawLen: raw.length, jwkKty: jwk.kty, jwkAlg: jwk.alg, sigLen: sig.byteLength,
    v1: await crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, pub2, sig, enc.encode("m")),
    v2: await crypto.subtle.verify({ name: "ECDSA", hash: "SHA-384" }, pair.publicKey, sig2, enc.encode("m")),
    vBad: await crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, pair.publicKey, sig, enc.encode("x")),
    pkcs8Len: pkcs8.byteLength, crv: pjwk.crv, hasD: typeof pjwk.d,
    notExtractable, wrongUsage, isKey: pair.publicKey instanceof CryptoKey, pubType: pair.publicKey.type,
  };
}"#,
    );
    assert_eq!(v["pt"], "secret");
    assert_eq!(v["tamper"], "OperationError");
    assert_eq!(v["rawLen"], 32);
    assert_eq!(v["jwkKty"], "oct");
    assert_eq!(v["jwkAlg"], "A256GCM");
    assert_eq!(v["sigLen"], 64);
    assert_eq!(v["v1"], true);
    assert_eq!(v["v2"], true);
    assert_eq!(v["vBad"], false);
    assert_eq!(v["pkcs8Len"], 138);
    assert_eq!(v["crv"], "P-256");
    assert_eq!(v["hasD"], "string");
    assert_eq!(v["notExtractable"], "InvalidAccessError");
    assert_eq!(v["wrongUsage"], "InvalidAccessError");
    assert_eq!(v["isKey"], true);
    assert_eq!(v["pubType"], "public");
}

#[test]
fn unsupported_and_caps() {
    let v = run_tool(
        r#"export default async function () {
  const out: Record<string, string> = {};
  const tryIt = async (k: string, f: () => any) => { try { await f(); out[k] = "ok"; } catch (e) { out[k] = e.name + (e instanceof DOMException ? "/dom" : ""); } };
  await tryIt("md5", () => crypto.subtle.digest("MD5", new Uint8Array(1)));
  await tryIt("sha1", () => crypto.subtle.digest("SHA-1", new Uint8Array(1)));
  await tryIt("rsa", () => crypto.subtle.generateKey({ name: "RSA-OAEP", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" }, true, ["encrypt"]));
  await tryIt("aes192", () => crypto.subtle.generateKey({ name: "AES-GCM", length: 192 }, true, ["encrypt"]));
  await tryIt("big", () => crypto.getRandomValues(new Uint8Array(65537)));
  await tryIt("exact", () => crypto.getRandomValues(new Uint8Array(65536)));
  await tryIt("float", () => crypto.getRandomValues(new Float64Array(2) as any));
  return out;
}"#,
    );
    assert_eq!(v["md5"], "NotSupportedError/dom");
    assert_eq!(v["sha1"], "NotSupportedError/dom");
    assert_eq!(v["rsa"], "NotSupportedError/dom");
    assert_eq!(v["aes192"], "NotSupportedError/dom");
    assert_eq!(v["big"], "QuotaExceededError/dom");
    assert_eq!(v["exact"], "ok");
    assert_eq!(v["float"], "TypeMismatchError/dom");
}

#[test]
fn random_values_fill_in_place_and_differ() {
    let v = run_tool(
        r#"export default function () {
  const a = new Uint32Array(8); const b = new Uint32Array(8);
  const same = crypto.getRandomValues(a) === a;
  crypto.getRandomValues(b);
  const view = new Uint8Array(new ArrayBuffer(32), 8, 8);
  crypto.getRandomValues(view);
  return { same, differ: a.join() !== b.join(), nonzero: a.some(x => x !== 0), viewFilled: view.some(x => x !== 0), outside: new Uint8Array(view.buffer, 0, 8).every(x => x === 0) };
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!({ "same": true, "differ": true, "nonzero": true, "viewFilled": true, "outside": true })
    );
}

#[test]
fn text_and_url_helpers() {
    let v = run_tool(
        r#"export default function () {
  const bytes = new TextEncoder().encode("héllo €");
  const s = new TextDecoder().decode(bytes);
  let fatal = "";
  try { new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array([0xff])); } catch (e) { fatal = e.name; }
  const u = new URL("/a b?x=1#frag", "https://Example.com:443/base/");
  u.searchParams.set("y", "two words");
  const p = new URLSearchParams({ q: "a&b", n: "1" });
  return { len: bytes.length, s, fatal, href: u.href, host: u.host, p: p.toString(), lossy: new TextDecoder().decode(new Uint8Array([0x61, 0xff])) };
}"#,
    );
    assert_eq!(v["len"], 10);
    assert_eq!(v["s"], "héllo €");
    assert_eq!(v["fatal"], "TypeError");
    assert_eq!(v["href"], "https://example.com/a%20b?x=1&y=two+words#frag");
    assert_eq!(v["host"], "example.com");
    assert_eq!(v["p"], "q=a%26b&n=1");
    assert_eq!(v["lossy"], "a\u{FFFD}");
}
