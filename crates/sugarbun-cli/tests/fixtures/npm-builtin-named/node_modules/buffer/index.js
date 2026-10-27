class Buffer extends Uint8Array {
  static from(s) { const b = new Buffer(s.length); for (let i = 0; i < s.length; i++) b[i] = s.charCodeAt(i); return b; }
  toString(enc) { if (enc === "hex") return Array.from(this, (x) => x.toString(16).padStart(2, "0")).join(""); return String.fromCharCode(...this); }
}
exports.Buffer = Buffer;
