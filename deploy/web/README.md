# Finishing the web page

`nsh package app --target web` writes the page, its manifest and its
icons. NSH's `Head` sets tags from the running page, which crawlers and
link previews do not run, so CI finishes the packaged site with
`finish.py` (after `nsh package`, before the deploy):

```sh
python3 deploy/web/finish.py dist/web/DexDrop https://dexdrop.vercel.app/
```

It is safe to run twice. It adds:

- to `index.html`: a title and description, the canonical address,
  `robots`, Open Graph and Twitter cards with `og.png` (1200 × 630) and its
  description, the home-screen names, structured data (a
  `WebApplication`), and `lang`/`dir`;
- the app's colors for the browser's UI: `theme-color` is the page's
  background in light (`#f6f7f9`) and dark (`#070707`), from
  `app/theme.json`, and the loading screen before the app draws is that
  background with the app's icon over the spinner, as the apps' launch
  screens;
- to `manifest.webmanifest`: the description, the colors, `lang`,
  categories, and a maskable icon (`icon-maskable-512.png`: the Android
  foreground on the adaptive icon's white, the arrows in the safe zone);
- `og.png`, `icon-maskable-512.png`, `privacy.html` (the privacy policy
  Google Play's listing links: docs/PLAY.md), `robots.txt` and
  `sitemap.xml` beside `index.html`.

The page stays a plain installable site: `display: standalone`, no service
worker, nothing cached by the page itself (`deploy/vercel/vercel.json`
revalidates `index.html` and the manifest on every visit).

## The images

`static/og.png` and `static/icon-maskable-512.png` are rendered from
`images/og.html` (the app's Home in its tokens) and the app's icons by
`images/render.js` with Playwright:

```sh
node deploy/web/images/render.js
```

Run it again when the icon, the tokens or the words change, and commit
the results.
