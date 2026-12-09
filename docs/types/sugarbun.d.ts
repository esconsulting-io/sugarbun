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
  /** Needs --allow-write. Appends in place; creates the file (0644) if missing. Refuses files with more than one hard link. */
  function appendText(path: string, text: string): void;
  /** Needs --allow-write. Appends in place; creates the file (0644) if missing. Refuses files with more than one hard link. */
  function appendBytes(path: string, data: Uint8Array | ArrayBuffer | ArrayBufferView): void;
  /** Needs --allow-write and --allow-read. Inserts before 1-based `line` (lineCount + 1 appends), keeping the file's line ending. */
  function insertLines(path: string, line: number, text: string): { lines: number };
  /** Needs --allow-write on a directory. A file, symlink (never its target) or empty directory; `recursive` removes a tree. */
  function remove(path: string, options?: { recursive?: boolean }): void;
  /** Needs --allow-write on directories covering both paths. Fails with AlreadyExists unless `overwrite`. */
  function rename(from: string, to: string, options?: { overwrite?: boolean }): void;
  function hostCall(name: string, payload: unknown): Promise<unknown>;
}
