#!/usr/bin/env python3
"""Finishes the packaged web page for the web (deploy/web/README.md).

`nsh package app --target web` writes the page, its manifest and its icons;
NSH's `Head` sets tags from the running page, which crawlers and link
previews do not run. This adds, in the files themselves:

- index.html: the description, the canonical address, Open Graph and
  Twitter cards with the social image, the app's colors for the browser's
  UI (its page background in light and dark, as the apps' launch screens),
  the home-screen names, favicons Google shows in results (192 px, a
  multiple of 48), structured data (the publisher, the site, the page and
  the WebApplication, linked as one graph), and a loading screen in the
  app's colors with its icon, name and what it does: the text crawlers
  that do not run WebAssembly read;
- manifest.webmanifest: the description, the colors, categories, a
  maskable icon, so a phone's launcher can shape it, and screenshots for
  the browsers' richer install dialog (a phone's and a computer's);
- favicon.ico (from the packaged icons), og.png, icon-maskable-512.png,
  the screenshots, privacy.html, robots.txt and sitemap.xml beside them.

No service worker and no cache of its own: the page is always the one
deployed (vercel.json: index.html and the manifest are never cached).

Usage: finish.py <site folder> [<site address>]
"""

import html
import json
import re
import shutil
import struct
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent

# The app's tokens (app/theme.json): the page's background, light and dark,
# and the primary color, in hex for the browser's UI.
LIGHT_BACKGROUND = "#f6f7f9"
DARK_BACKGROUND = "#0a0a0c"
LIGHT_FOREGROUND = "#141414"
DARK_FOREGROUND = "#e6e6ea"
PRIMARY = "#0c5cf5"

TITLE = "DexDrop: send files to your phone or computer from a browser"
SHORT_TITLE = "DexDrop"
DESCRIPTION = (
    "Send files and text from this browser to a phone or computer with "
    "DexDrop, or take what it sends you. Encrypted end to end, nothing to "
    "install, no account."
)
TAGLINE = "Send files to your phone or computer from this browser. Encrypted end to end, no account."
PUBLISHER = "Orbitra Tech (Pvt) Ltd"
SOURCE = "https://github.com/orbitratechnology/dexdrop"
# What the web page does, for structured data (what the page itself says).
FEATURES = [
    "Send files and text from a browser to a phone or computer with DexDrop",
    "Receive files a device sends to the browser",
    "End-to-end encryption, with a number to compare on both screens",
    "No account and nothing to install",
]
# The app's screens, from the headless tests' pictures (app/tests/web.rs,
# docs/screenshots/web): the manifest's install dialog and structured data.
SCREENSHOTS = [
    {
        "from": "docs/screenshots/web/phone-home.png",
        "src": "screenshot-narrow.png",
        "form_factor": "narrow",
        "label": "Send files from a phone's browser: paste the device's invitation, add files, Send",
    },
    {
        "from": "docs/screenshots/web/wide-home.png",
        "src": "screenshot-wide.png",
        "form_factor": "wide",
        "label": "Send files from a computer's browser: the device and the files side by side",
    },
]


def png_size(path: Path) -> tuple[int, int]:
    """A PNG's width and height, from its header."""
    return struct.unpack(">II", path.read_bytes()[16:24])


def shot_size(shot: dict) -> tuple[int, int]:
    return png_size(REPO / shot["from"])


IMAGE_ALT = (
    "DexDrop: send files between your phone, computer and browser. The app's "
    "home screen with Send and Receive."
)


def structured_data(site: str) -> dict:
    """One graph: who publishes DexDrop, the site, this page and the app
    it is. Only what is true and shown: no ratings or reviews (Google's
    software rich result asks for them; DexDrop has none to show yet)."""
    org = {
        "@type": "Organization",
        "@id": f"{site}#publisher",
        "name": PUBLISHER,
        "url": "https://github.com/orbitratechnology",
        "sameAs": ["https://github.com/orbitratechnology"],
    }
    website = {
        "@type": "WebSite",
        "@id": f"{site}#website",
        "url": site,
        "name": "DexDrop",
        "description": DESCRIPTION,
        "inLanguage": "en",
        "publisher": {"@id": org["@id"]},
    }
    app = {
        "@type": "WebApplication",
        "@id": f"{site}#app",
        "name": "DexDrop",
        "url": site,
        "description": DESCRIPTION,
        "applicationCategory": "UtilitiesApplication",
        "applicationSubCategory": "File transfer",
        "operatingSystem": "Any (web browser), iOS, Android, macOS, Windows, Linux",
        "browserRequirements": "Requires JavaScript and WebAssembly.",
        "inLanguage": "en",
        "isAccessibleForFree": True,
        "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"},
        "featureList": FEATURES,
        "image": f"{site}og.png",
        "screenshot": [
            {
                "@type": "ImageObject",
                "url": f"{site}{shot['src']}",
                "width": shot_size(shot)[0],
                "height": shot_size(shot)[1],
                "caption": shot["label"],
            }
            for shot in SCREENSHOTS
        ],
        "publisher": {"@id": org["@id"]},
        "sameAs": [SOURCE],
    }
    page = {
        "@type": "WebPage",
        "@id": site,
        "url": site,
        "name": TITLE,
        "description": DESCRIPTION,
        "inLanguage": "en",
        "isPartOf": {"@id": website["@id"]},
        "mainEntity": {"@id": app["@id"]},
        "primaryImageOfPage": {
            "@type": "ImageObject",
            "url": f"{site}og.png",
            "width": 1200,
            "height": 630,
        },
    }
    return {"@context": "https://schema.org", "@graph": [org, website, page, app]}


def head(site: str, icon192: str | None) -> str:
    image = f"{site}og.png"
    data = structured_data(site)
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
        # Favicons: Google shows a multiple of 48 px in results; the ICO at
        # the root is what browsers and tools ask for without a link.
        '<link rel="icon" href="favicon.ico" sizes="32x32 192x192">',
        *(
            [f'<link rel="icon" type="image/png" sizes="192x192" href="{e(icon192)}">']
            if icon192
            else []
        ),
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
        # The name and what it does under the icon, fading in with the
        # spinner (a fast load shows neither): the page's text before the
        # app draws, for people and for crawlers that run no WebAssembly.
        "#status h1{margin:6px 0 0;font-size:22px;font-weight:700;letter-spacing:-.2px}"
        "#status p{margin:0;max-width:320px;opacity:.7;text-wrap:balance}"
        "#status h1,#status p{animation:appear .2s .4s both}"
        f"#status .spinner{{border-top-color:{PRIMARY}}}"
        "@media (prefers-reduced-motion:reduce){#status .spinner{animation:appear .2s .4s both}}"
        "</style>",
    ]
    return "\n".join(tags) + "\n"


def finish_index(index: Path, site: str, manifest_text: str) -> None:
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
        icon192 = re.search(r'"src":\s*"(icons/192\.[^"]+)"', manifest_text)
        page = page.replace(
            "</head>", head(site, icon192.group(1) if icon192 else None) + "</head>", 1
        )
    # The app's icon above the spinner while the page loads (decorative:
    # the status says "Loading").
    touch = re.search(r'<link rel="apple-touch-icon" href="([^"]+)">', page)
    if touch and 'class="brand"' not in page:
        page = page.replace(
            '<div class="spinner"',
            f'<img class="brand" src="{touch.group(1)}" alt="" width="72" height="72">'
            f"<h1>DexDrop</h1><p>{html.escape(TAGLINE)}</p>"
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
    app["screenshots"] = [
        {
            "src": shot["src"],
            "sizes": "{}x{}".format(*shot_size(shot)),
            "type": "image/png",
            "form_factor": shot["form_factor"],
            "label": shot["label"],
        }
        for shot in SCREENSHOTS
    ]
    # The page is the app: no store app is preferred over it.
    app["prefer_related_applications"] = False
    manifest.write_text(json.dumps(app, indent=2) + "\n")


def favicon(out: Path, manifest_text: str) -> None:
    """favicon.ico from the packaged icons: an ICO of PNGs (32 and 192
    px), as browsers have read since Windows Vista, so it always is the
    app's icon."""
    page = (out / "index.html").read_text()
    paths = re.findall(r'href="(icons/32\.[^"]+\.png)"', page) + re.findall(
        r'"src":\s*"(icons/192\.[^"]+\.png)"', manifest_text
    )
    images = [(out / p).read_bytes() for p in dict.fromkeys(paths) if (out / p).exists()]
    # An ICO names sizes up to 256 px.
    images = [png for png in images if max(struct.unpack(">II", png[16:24])) <= 256]
    if not images:
        return
    header = struct.pack("<HHH", 0, 1, len(images))
    entries, offset = b"", 6 + 16 * len(images)
    for png in images:
        width, height = struct.unpack(">II", png[16:24])
        entries += struct.pack(
            "<BBBBHHII", width % 256, height % 256, 0, 0, 1, 32, len(png), offset
        )
        offset += len(png)
    (out / "favicon.ico").write_bytes(header + entries + b"".join(images))


def main() -> None:
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    out = Path(sys.argv[1])
    site = sys.argv[2] if len(sys.argv) > 2 else "https://dexdrop.vercel.app/"
    if not site.endswith("/"):
        site += "/"
    manifest_text = (out / "manifest.webmanifest").read_text()
    finish_index(out / "index.html", site, manifest_text)
    finish_manifest(out / "manifest.webmanifest")
    favicon(out, manifest_text)
    for f in (HERE / "static").iterdir():
        shutil.copy(f, out / f.name)
    for shot in SCREENSHOTS:
        shutil.copy(REPO / shot["from"], out / shot["src"])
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
