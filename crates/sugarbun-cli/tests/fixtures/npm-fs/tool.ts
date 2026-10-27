import { read } from "fs-lib";
export default function () { return read("/etc/hostname"); }
