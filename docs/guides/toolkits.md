# Toolkits

A toolkit exports named functions. The host inspects them before deciding which
tools to expose. Save this as `math.ts`:

```ts
/** Add two numbers. */
export function add(a: number, b: number): number {
  return a + b;
}
```

```sh
sugarbun inspect math.ts
sugarbun run math.ts --export add --args '{"a":2,"b":3}'
# stdout: 5
sugarbun bundle math.ts --toolkit -o math.sugar
sugarbun run math.sugar --export add --args '{"a":2,"b":3}'
# stdout: 5
```

Arguments to a named export are a JSON object keyed by parameter name, unlike
the default export's single JSON argument. Inspection never executes the tool.
Its JSON contains `tools` and `diagnostics`; CLI exit 3 can still contain a useful
inspection result. Python returns that result with `ok == False`.

Schemas come from syntax, not the TypeScript compiler. Use explicit parameter
types and inspect the result. Supported constructs include primitive types, arrays, object literals,
Record and Array. Other type references (including local aliases), unions and
unsupported type syntax silently fall back to a string schema; inspection.ok
can still be true. Imported type resolution and full TypeScript checking are
not provided. For example, `type Count = number; export function f(n: Count)
{ return n; }` reports n as string, not number. Prefer an explicit `n: number`
and assert the inspected schema in your integration tests. `integer` is a schema annotation; the editor declaration in
`docs/types/sugarbun.d.ts` aliases it to `number` for TypeScript. The extracted
schema does not itself authorize an operation or replace host validation.

JSDoc description and raw `jsdoc_tags` are metadata. A tag mentioning a host or
permission grants nothing. Never turn untrusted tags into grants automatically.

Toolkit bare imports must be explicitly supplied modules. For example, save
`export const unit = "items";` as `units.ts`, import `unit` from `"units"` in your
toolkit and use `--module=units=units.ts` for bundling/running, or
`--module=units` for inspection. Python uses `modules={"units": source_text}`.
Python module source strings support Unicode independently of the host locale;
their staged files use UTF-8, matching source passed on stdin.
Relative source imports follow project-root rules. See [npm](npm.md).

For reusable processes and teardown, continue with [workers](workers.md).
