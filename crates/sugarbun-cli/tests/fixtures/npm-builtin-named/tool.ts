import { EventEmitter } from "events";
import { Buffer } from "buffer";

export default function () {
  const e = new EventEmitter();
  let got = "";
  e.on("x", (v: string) => (got = v));
  e.emit("x", "fired");
  return { got, hex: Buffer.from("hi").toString("hex") };
}
