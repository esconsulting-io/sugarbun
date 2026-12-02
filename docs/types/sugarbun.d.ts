/** Schema annotation: runtime values are ordinary JavaScript numbers. */
type integer = number;
/** SugarBun-specific globals. Standard Web APIs are a supported subset only. */
declare namespace sugarbun {
  namespace env { function get(name: string): string | undefined; }
  function readText(path: string): string;
  function readBytes(path: string): Uint8Array;
  function hostCall(name: string, payload: unknown): Promise<unknown>;
}
