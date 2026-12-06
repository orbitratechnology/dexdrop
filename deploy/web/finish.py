#!/usr/bin/env python3
"""Finishes the packaged web page for the web (deploy/web/README.md).

`nsh package app --target web` writes the page, its manifest and its icons;
NSH's `Head` sets tags from the running page, which crawlers and link
previews do not run. This adds, in the files themselves:

- index.html: the description, the canonical address, Open Graph and
  Twitter cards with the social image, the app's colors for the browser's
  UI (its page background in light and dark, as the apps' launch screens),
  the home-screen names, structured data (a WebApplication), and a loading
  screen in the app's colors with its icon;
- manifest.webmanifest: the description, the colors, categories, and a
  maskable icon, so a phone's launcher can shape it;
- og.png, icon-maskable-512.png, privacy.html, robots.txt and sitemap.xml beside them.

No service worker and no cache of its own: the page is always the one
deployed (vercel.json: index.html and the manifest are never cached).

Usage: finish.py <site folder> [<site address>]
"""

import html
import json
import re
import shutil
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent

# The app's tokens (app/theme.json): the page's background, light and dark,
# and the primary color, in hex for the browser's UI.
LIGHT_BACKGROUND = "#f6f7f9"
DARK_BACKGROUND = "#070707"
LIGHT_FOREGROUND = "#141414"
DARK_FOREGROUND = "#f4f3ee"
PRIMARY = "#0c5cf5"

TITLE = "DexDrop: send files to your phone or computer from a browser"
SHORT_TITLE = "DexDrop"
DESCRIPTION = (
    "Send files and text from this browser to a phone or computer with "
    "DexDrop, or take what it sends you. Encrypted end to end, nothing to "
    "install, no account."
)
IMAGE_ALT = (
    "DexDrop: send files between your phone, computer and browser. The app's "
    "home screen with Send and Receive."
)


def head(site: str) -> str:
    image = f"{site}og.png"
    data = {
        "@context": "https://schema.org",
        "@type": "WebApplication",
        "name": "DexDrop",
        "url": site,
        "description": DESCRIPTION,
        "applicationCategory": "UtilitiesApplication",
        "operatingSystem": "Any (web browser), iOS, Android, macOS, Windows, Linux",
        "browserRequirements": "Requires JavaScript and WebAssembly.",
        "image": image,
        "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"},
    }
    e = html.escape
    tags = [
        f'<meta name="description" content="{e(DESCRIPTION)}">',
        f'<link rel="canonical" href="{e(site)}">',
        '<meta name="robots" content="index, follow">',
        '<meta name="application-name" content="DexDrop">',
        '<meta name="apple-mobile-web-app-title" content="DexDrop">',
        '<meta name="mobile-web-app-capable" content="yes">',
        '<meta name="apple-mobile-web-app-capable" content="yes">',
        '<meta name="apple-mobile-web-app-status-bar-style" content="default">',
        '<meta name="format-detection" content="telephone=no">',
        '<meta property="og:type" content="website">',
        '<meta property="og:site_name" content="DexDrop">',
        f'<meta property="og:title" content="{e(TITLE)}">',
        f'<meta property="og:description" content="{e(DESCRIPTION)}">',
        f'<meta property="og:url" content="{e(site)}">',
        f'<meta property="og:image" content="{e(image)}">',
        '<meta property="og:image:type" content="image/png">',
        '<meta property="og:image:width" content="1200">',
        '<meta property="og:image:height" content="630">',
        f'<meta property="og:image:alt" content="{e(IMAGE_ALT)}">',
        '<meta property="og:locale" content="en_US">',
        '<meta name="twitter:card" content="summary_large_image">',
        f'<meta name="twitter:title" content="{e(TITLE)}">',
        f'<meta name="twitter:description" content="{e(DESCRIPTION)}">',
        f'<meta name="twitter:image" content="{e(image)}">',
        f'<meta name="twitter:image:alt" content="{e(IMAGE_ALT)}">',
        '<script type="application/ld+json">'
        + json.dumps(data, separators=(",", ":")).replace("</", "<\\/")
        + "</script>",
        # The loading screen in the app's colors, before the app draws:
        # the page's background (no white flash in dark), the icon over
        # NSH's spinner in the primary color.
        "<style>"
        ":root{color-scheme:light dark}"
        f"html,body{{background:light-dark({LIGHT_BACKGROUND},{DARK_BACKGROUND});"
        f"color:light-dark({LIGHT_FOREGROUND},{DARK_FOREGROUND})}}"
        "#status .brand{width:72px;height:72px;border-radius:18px}"
        f"#status .spinner{{border-top-color:{PRIMARY}}}"
        "@media (prefers-reduced-motion:reduce){#status .spinner{animation:appear .2s .4s both}}"
        "</style>",
    ]
    return "\n".join(tags) + "\n"


def finish_index(index: Path, site: str) -> None:
    page = index.read_text()
    page = page.replace('<html lang="en">', '<html lang="en" dir="ltr">', 1)
    page = page.replace("<title>DexDrop</title>", f"<title>{html.escape(TITLE)}</title>", 1)
    # The browser's UI in the page's background, as the apps' launch
    # screens: not NSH's plain white and black.
    page = re.sub(
        r'<meta name="theme-color" content="[^"]*" media="\(prefers-color-scheme: light\)">',
        f'<meta name="theme-color" content="{LIGHT_BACKGROUND}" media="(prefers-color-scheme: light)">',
        page,
    )
    page = re.sub(
        r'<meta name="theme-color" content="[^"]*" media="\(prefers-color-scheme: dark\)">',
        f'<meta name="theme-color" content="{DARK_BACKGROUND}" media="(prefers-color-scheme: dark)">',
        page,
    )
    if 'name="description"' not in page:
        page = page.replace("</head>", head(site) + "</head>", 1)
    # The app's icon above the spinner while the page loads (decorative:
    # the status says "Loading").
    touch = re.search(r'<link rel="apple-touch-icon" href="([^"]+)">', page)
    if touch and 'class="brand"' not in page:
        page = page.replace(
            '<div class="spinner"',
            f'<img class="brand" src="{touch.group(1)}" alt="" width="72" height="72">'
            '<div class="spinner"',
            1,
        )
    page = page.replace(
        '<div id="nojs">DexDrop needs JavaScript.</div>',
        '<div id="nojs">DexDrop needs JavaScript to send and receive files in this browser.</div>',
        1,
    )
    index.write_text(page)


def finish_manifest(manifest: Path) -> None:
    app = json.loads(manifest.read_text())
    app.update(
        {
            "name": "DexDrop",
            "short_name": SHORT_TITLE,
            "description": DESCRIPTION,
            "lang": "en",
            "dir": "ltr",
            "display": "standalone",
            "orientation": "any",
            "background_color": LIGHT_BACKGROUND,
            "theme_color": LIGHT_BACKGROUND,
            "categories": ["utilities", "productivity"],
        }
    )
    icons = [i for i in app.get("icons", []) if i.get("purpose") != "maskable"]
    for icon in icons:
        icon.setdefault("purpose", "any")
    icons.append(
        {
            "src": "icon-maskable-512.png",
            "sizes": "512x512",
            "type": "image/png",
            "purpose": "maskable",
        }
    )
    app["icons"] = icons
    manifest.write_text(json.dumps(app, indent=2) + "\n")


def main() -> None:
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    out = Path(sys.argv[1])
    site = sys.argv[2] if len(sys.argv) > 2 else "https://dexdrop.vercel.app/"
    if not site.endswith("/"):
        site += "/"
    finish_index(out / "index.html", site)
    finish_manifest(out / "manifest.webmanifest")
    for f in (HERE / "static").iterdir():
        shutil.copy(f, out / f.name)
    (out / "robots.txt").write_text(f"User-agent: *\nAllow: /\n\nSitemap: {site}sitemap.xml\n")
    (out / "sitemap.xml").write_text(
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
        f"  <url><loc>{html.escape(site)}</loc></url>\n"
        f"  <url><loc>{html.escape(site)}privacy.html</loc></url>\n"
        "</urlset>\n"
    )


if __name__ == "__main__":
    main()
