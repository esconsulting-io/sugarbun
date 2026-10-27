// Build step: turn a markdown guidelines file into the JSON module that
// reviewer.ts imports. The bundler reads only source and `.json` files, so
// markdown goes in through this step, and `sugarbun bundle` then carries the
// text inside the `.sugar` file. Only this step gets a read grant, for one
// file. The review run gets none.
//
//   cd examples/agents/cursor-code-reviewer
//   sugarbun run embed-instructions.ts --allow-read=instructions.md > instructions.json
//
// Another file: --allow-read=team.md --args='{"path":"team.md"}'

type Args = { path?: string };

export default function (args: Args = {}) {
  const path = args.path ?? "instructions.md";
  const text = sugarbun.readText(path);
  if (!text.trim()) throw new Error(`${path} is empty`);
  return { source: path.split("/").pop(), text };
}
