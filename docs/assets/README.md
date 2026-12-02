# Visual assets

SugarBun's curved bun symbol and wordmark are paired with the supplied
ES Consulting parent-company artwork. The incisions in the symbol are actual
transparent cutouts. SVG lettering is outlined, so viewing an asset does not
require an installed font or an external font request.

## Files and use

Use the light variants on light backgrounds and the dark variants on dark
backgrounds. Preserve the supplied company artwork's proportions, colors, and
built-in opacity. The README always uses the dark hero, with a smaller-screen
composition at widths up to 600 px and the dark desktop image as the fallback.
Light hero variants remain available for other uses. All graphics are static.

- Icons: [light](brand/icon-light.svg), [dark](brand/icon-dark.svg).
- Wordmarks: [light](brand/wordmark-light.svg), [dark](brand/wordmark-dark.svg).
- Parent-company lockups: [light](brand/lockup-light.svg), [dark](brand/lockup-dark.svg).
- Desktop heroes: [light](brand/hero-light.png), [dark](brand/hero-dark.png).
- Mobile heroes: [light](brand/hero-mobile-light.png), [dark](brand/hero-mobile-dark.png).
- Architecture overview: [wide](diagrams/overview.png), [stacked](diagrams/overview-mobile.png).
- Detailed [Linux strict boundary diagram](diagrams/linux-strict.png).

The overview shows source preparation, a separate execution worker, and JSON
returned to the caller. Network and file reads go through the parent. The Linux
diagram is specifically for Linux strict mode: seccomp, an empty network namespace,
and Nono-managed Landlock apply to the untrusted worker. macOS strict uses
Nono-managed Seatbelt, a different policy mechanism rather than the Linux syscall
allowlist or a network namespace. Compatibility mode opts out of these kernel
policies; Android research runs in-process. Application callbacks remain trusted
host code. These are visual summaries of the [security model](../security.md),
not separate security guarantees.

## Sources and rights

The selected curved symbol, SugarBun lettering, and layouts were created for
this project on December 1, 2026. The editable design master is retained in
[Paper](https://app.paper.design/file/01M8S402ABKSP71RJ6D52S0VSW/p-3-0).
PNGs are exports of those boards; the SVG symbol and
lettering remain editable vectors. No downloaded internal brand-reference
packages are included here.

The parent-company mark is the unmodified artwork supplied by
[ES Consulting](https://esconsulting.io) from its owner-provided Logos folder:

| Supplied file | SHA-256 of the original file |
| --- | --- |
| `es-consulting-logo-on-paper.svg` | `71a5b89ca3c3c44c0ee87404280e350f1fe908c529c7fa9797bf63a379e2df90` |
| `es-consulting-logo-on-ink.svg` | `8568182b382a189b480d392e2a5d9ea44b76aad9b4061e1d015835322ef3b03a` |

Use of that supplied artwork in SugarBun was authorized by the project owner.
The repository's code license should not be read as a grant of trademark rights
or a separate license to repurpose the company identity. No trademark clearance
is asserted for the new project symbol.

Typography uses [Geist](https://github.com/vercel/geist-font), by Vercel and
Basement Studio, under the [SIL Open Font License 1.1](brand/geist-OFL.txt).
The vector wordmark was outlined from the Regular and Medium TTF files at
[upstream revision ef2597c](https://github.com/vercel/geist-font/tree/ef2597cfc42f4797676df105517ccc0a1cfa6569).
No font binaries are needed to view these exports.

## Maintenance

Keep the prose documentation authoritative when behavior changes. Update the
diagram and its alternative text together. Do not remove the platform
distinctions or place untrusted application callbacks inside the worker boundary.
Use the SVGs for rescaling; avoid resizing the parent mark disproportionately.

The December 2 diagrams describe preparation in the calling process, outside
worker limits; they do not claim the deferred preparation helper is present.
Editable JSX exports accompany the [wide overview](source/overview.jsx),
[mobile overview](source/overview-mobile.jsx), and
[Linux diagram](source/linux-strict.jsx), with their [design tokens](source/tokens.css).
They use the Geist and Geist Mono fonts. Update the Paper master and export PNGs
at 1x (1200×680, 640×1130, and 1440×900 respectively), then refresh these source
exports so the diagrams can also be maintained from the repository.

All assets are linked above so the documentation link check also verifies their
presence in source archives and installed-package documentation. The executable's
offline security help uses a descriptive diagram reference; its explanation
remains usable without images or a source checkout.
