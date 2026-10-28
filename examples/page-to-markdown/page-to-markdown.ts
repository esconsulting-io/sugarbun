// Fetch a web page, find its main article with Mozilla's Readability, and
// return that article as Markdown, converted by Turndown.
//
//   (cd examples/page-to-markdown && npm ci --ignore-scripts)
//   sugarbun run examples/page-to-markdown/page-to-markdown.ts --allow-net=en.wikipedia.org \
//     --args '{"url": "https://en.wikipedia.org/wiki/Markdown"}'
//
// Grant the page's host with --allow-net, and any host it redirects to.
//
// The DOM is linkedom's worker build, a DOM in plain JavaScript. jsdom needs
// node:vm, node:fs, and undici's sockets, so it does not bundle. Turndown
// resolves to its browser build, which converts the DOM node it is given and
// never parses HTML itself.

import { Readability } from "@mozilla/readability";
import { parseHTML } from "linkedom/worker";
import TurndownService from "turndown";

const DEFAULT_USER_AGENT =
  "Mozilla/5.0 (compatible; sugarbun-page-to-markdown/0.1; +https://github.com/esconsulting-io/sugarbun)";

type Args = {
  /** The page to fetch, http or https. */
  url: string;
  /** The User-Agent header for the request. */
  userAgent?: string;
};

export default async function ({ url, userAgent }: Args): Promise<string> {
  if (!url) throw new TypeError("url is required");
  const res = await fetch(url, {
    headers: { "user-agent": userAgent || DEFAULT_USER_AGENT, accept: "text/html,application/xhtml+xml" },
  });
  if (!res.ok) throw new Error(`${url} answered ${res.status}`);
  const pageUrl = res.url || url;

  // linkedom takes the base URI from <base href> or from window.location, so
  // relative links and images in the article resolve against the page.
  const { document } = parseHTML(await res.text(), { location: new URL(pageUrl) });
  const base = document.querySelector("base[href]");
  if (base) base.setAttribute("href", new URL(base.getAttribute("href")!, pageUrl).href);

  const article = new Readability(document, { serializer: (el: Node) => el }).parse();
  if (!article?.content) throw new Error(`no article found in ${pageUrl}`);

  const turndown = new TurndownService({ headingStyle: "atx", codeBlockStyle: "fenced" });
  const markdown = turndown.turndown(article.content as unknown as HTMLElement).trim();
  const title = article.title?.trim();
  return title ? `# ${title}\n\n${markdown}\n` : `${markdown}\n`;
}
