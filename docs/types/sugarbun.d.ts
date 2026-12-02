/** Schema annotation: runtime values are ordinary JavaScript numbers. */
type integer = number;
/** SugarBun-specific globals. Standard Web APIs are a supported subset only. */
declare namespace sugarbun {
  namespace env { function get(name: string): string | undefined; }
  function readText(path: string): string;
  function readBytes(path: string): Uint8Array;
  /** Options for writeText/writeBytes. "create" (default) fails with AlreadyExists if the path exists; "overwrite" atomically replaces a regular file or creates it. */
  interface WriteOptions { mode?: "create" | "overwrite"; }
  /** Needs --allow-write. New files are mode 0644. */
  function writeText(path: string, text: string, options?: WriteOptions): void;
  /** Needs --allow-write. New files are mode 0644. */
  function writeBytes(path: string, data: Uint8Array | ArrayBuffer | ArrayBufferView, options?: WriteOptions): void;
  /** Needs --allow-write on a directory. New directories are mode 0755. */
  function mkdir(path: string, options?: { recursive?: boolean }): void;
  function hostCall(name: string, payload: unknown): Promise<unknown>;
}
