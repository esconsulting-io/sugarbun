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
  /** Bytes a host call or stream accepts: copied, any view's own range only. */
  type HostBytes = Uint8Array | ArrayBuffer | ArrayBufferView;
  /** Warm worker calls with a host handler only. JSON and bytes together fit --max-body-mb. Rejects if the host answers with bytes. */
  function hostCall(name: string, payload?: unknown, bytes?: HostBytes): Promise<unknown>;
  /** As hostCall, and resolves with the host's bytes too (empty when it sent none). */
  function hostCallBytes(name: string, payload?: unknown, bytes?: HostBytes): Promise<{ value: unknown; bytes: Uint8Array }>;
  /** A two-way byte stream with the host, in chunks of at most 64 KiB with four chunks of credit per direction. Not limited by --max-body-mb. The host's JSON answer settles `result`, ends `readable` and fails further writes. Cancelling `readable` or aborting `writable` ends both directions. */
  interface HostStream {
    readonly writable: WritableStream<HostBytes | string>;
    readonly readable: ReadableStream<Uint8Array>;
    readonly result: Promise<unknown>;
  }
  /** Warm worker calls with a host handler only. At most two per call, counted in the eight in-flight host calls; a third throws. */
  function hostStream(name: string, payload?: unknown): HostStream;
}
