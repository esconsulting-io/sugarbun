# npm dependencies

SugarBun bundles installed JavaScript dependencies. It does not run npm or
install packages. Dependency installation runs on your machine with your rights;
review package provenance and install scripts before trusting them.

This pinned example requires Node/npm and network access only for installation:

```sh
mkdir sugarbun-npm-demo
cd sugarbun-npm-demo
npm init -y
npm install --save-exact --ignore-scripts lodash-es@4.17.21
cat > tool.ts <<'EOF'
import { chunk } from "lodash-es";
export default function () { return chunk([1, 2, 3], 2); }
EOF
sugarbun run tool.ts
# stdout: [[1,2],[3]]
```

Keep `package.json` and `package-lock.json`; subsequent installs use
`npm ci --ignore-scripts`. This guide's package example is opt-in because it
contacts the registry. The required docs smoke test uses no npm/network.

The project root is the nearest `package.json` ancestor below your home/root,
or the source entry's directory when none exists. Relative imports and symlinks
must resolve inside it. The bundle reads supported JS/TS/JSON sources only.
A high-level monorepo package.json widens that readable source tree. Use a
separate staging directory for untrusted submissions.

When present, npm lockfile resolved URLs must be HTTPS registry tarballs with
integrity values. This is a source-policy check, not a cryptographic validation
of every file already in node_modules. SugarBun does not require a lockfile in
every project or authenticate its author. Enforce provenance in your installer.

Static Node built-ins, `node:` imports, URL, `npm:` and `jsr:` specifiers are not
supported. Dependencies that need Node `fs`, `net`, `process` or native addons
will not work. Some guarded globals and dependency-only dynamic Node imports
produce warnings; taking those code paths still fails at runtime. Passing
`check` is not proof every package code path is compatible. See
[JavaScript APIs](../reference/javascript.md).

Toolkits intentionally allow only host-supplied bare modules; ordinary npm
bundling is available for default-export tools (`toolkit=False` in a worker).
