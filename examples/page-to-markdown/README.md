# Page to Markdown

A sugarbun tool that fetches a web page, finds its main article with Mozilla's [Readability](https://github.com/mozilla/readability), and returns that article as Markdown, converted by [Turndown](https://github.com/mixmark-io/turndown). Navigation, sidebars, and footers are dropped, and relative links and images resolve against the page's URL.

It is one tool with a default export, not a toolkit: toolkits import only relative paths and modules the host supplies, never npm packages.

## Install

SugarBun never runs npm. Install the locked dependencies yourself first:

```bash
cd examples/page-to-markdown
npm ci --ignore-scripts
```

## Run

Pass the URL in `--args` and grant its host with `--allow-net`. A page that redirects to another host needs that host too. Commands run from the repository root, with a built `sugarbun` on `PATH`; on Linux a run can use a delegated cgroup for kernel resource caps (see [CONTRIBUTING.md](../../CONTRIBUTING.md)).

```bash
sugarbun run examples/page-to-markdown/page-to-markdown.ts --allow-net=en.wikipedia.org \
  --args '{"url": "https://en.wikipedia.org/wiki/Markdown"}'
```

stdout is the Markdown as a JSON string. It starts with the article's title as a heading:

```
"# Markdown\n\nFrom Wikipedia, the free encyclopedia\n\n...**Markdown**[\\[9\\]](https://en.wikipedia.org/wiki/Markdown#cite_note-philosophy-9) is a [lightweight markup language](https://en.wikipedia.org/wiki/Lightweight_markup_language \"Lightweight markup language\") for creating ..."
```

Pipe it through `jq -r .` for plain Markdown.

| Argument | Default | Meaning |
| --- | --- | --- |
| `url` | required | The page to fetch, https |
| `userAgent` | `Mozilla/5.0 (compatible; sugarbun-page-to-markdown/0.1; +https://github.com/esconsulting-io/sugarbun)` | The `User-Agent` header for the request. Some sites refuse unknown agents. |

```bash
sugarbun run examples/page-to-markdown/page-to-markdown.ts --allow-net=en.wikipedia.org \
  --args '{"url": "https://en.wikipedia.org/wiki/Markdown", "userAgent": "my-agent/1.0 (me@example.com)"}'
```

A response body is capped at 1 MiB. Raise the cap for a long page with `--max-body-mb=N`. A page that is not OK (`404`, say) or has no article Readability can find fails the run with exit 1 and the reason on stderr.

Bundle it once, and run the `.sugar` file without `node_modules`:

```bash
sugarbun bundle examples/page-to-markdown/page-to-markdown.ts -o page-to-markdown.sugar
sugarbun run page-to-markdown.sugar --allow-net=en.wikipedia.org --args '{"url": "https://en.wikipedia.org/wiki/Markdown"}'
```

## The packages

| Package | Version | Import |
| --- | --- | --- |
| `linkedom` | 0.18.14 | `linkedom/worker`, linkedom's own build for workers: one ES module with its dependencies inside |
| `@mozilla/readability` | 0.6.0 | `@mozilla/readability` |
| `turndown` | 7.2.4 | `turndown`, which resolves to Turndown's browser build through its `browser` field |

The DOM is linkedom, not jsdom. jsdom imports `node:vm`, `node:fs`, `node:url`, `node:stream`, and `node:zlib`, and its fetch layer (undici) imports `node:net` and `node:http`, so it fails the bundle. linkedom's main entry does not bundle either: it imports `parse` from `@acemir/cssom`, whose `browser` field points at a script with no exports. The `linkedom/worker` build has that code inside it already.

Readability returns the article's root element (its `serializer` option), and Turndown converts that element directly. Turndown's browser build parses HTML only when it is handed a string, so its HTML parser is never needed, and the Node build's `domino` is not in the bundle.

The bundle reports warnings, and all are expected. Each is code guarded by a check that passes in sugarbun:

- `linkedom/worker` decodes base64 with `atob` and falls back to `Buffer` only when `atob` is missing. sugarbun has `atob`.
- It tries `require("cssstyle")` inside a `try` and continues without it.
- It finds an error constructor on `globalThis` first and reaches its `eval` fallback only when that fails.

## Test

`crates/sugarbun-cli/tests/page_to_markdown.rs` runs `npm ci --ignore-scripts` here, then runs the tool against an HTML article served by a local HTTPS server (the run gets only that server's port, `--allow-private-net`, and its test CA). It checks the title heading, that navigation and footer are gone, absolute links and images, lists, code blocks, both the default and a custom `User-Agent`, and the refusal without `--allow-net`. One live run against `https://en.wikipedia.org/wiki/Markdown` skips with `SKIP_NETWORK_TESTS=1` or when the page cannot be reached.

```bash
scripts/setup-cgroup.sh -- cargo test -p sugarbun-cli --test page_to_markdown
```
