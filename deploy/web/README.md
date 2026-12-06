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
  description, the home-screen names, favicons (the 192 px icon, a
  multiple of 48 as Google's results want, and `favicon.ico`), structured
  data (one JSON-LD graph: the publisher, the site, the page and the
  `WebApplication` with its features and screenshots; no ratings or
  reviews, which DexDrop has none of), and `lang`/`dir`;
- the loading screen's text: the app's name (`<h1>`) and what it does
  (`<p>`) under its icon, fading in with the spinner. It is what crawlers
  that run no WebAssembly read; NSH hides it when the app draws. The app's
  own page is marked up too (`app/src/web.rs`: headings, `main`, `p`,
  `footer`, links), and its tab title is `web::TITLE`, which must stay
  `TITLE` here (`app/tests/web.rs` checks);
- the app's colors for the browser's UI: `theme-color` is the page's
  background in light (`#f6f7f9`) and dark (`#070707`), from
  `app/theme.json`, and the loading screen before the app draws is that
  background with the app's icon over the spinner, as the apps' launch
  screens;
- to `manifest.webmanifest`: the description, the colors, `lang`,
  categories, a maskable icon (`icon-maskable-512.png`: the Android
  foreground on the adaptive icon's white, the arrows in the safe zone),
  and screenshots for the richer install dialog (`screenshot-narrow.png`
  and `screenshot-wide.png`, copied from the headless tests' pictures in
  `docs/screenshots/web`, their sizes read from the files);
- `favicon.ico`, built from the packaged 32 and 192 px icons (an ICO of
  PNGs), so it is always the app's icon;
- `og.png`, `icon-maskable-512.png`, `privacy.html` (the privacy policy
  Google Play's listing links: docs/PLAY.md), `robots.txt` and
  `sitemap.xml` beside `index.html`.

The page stays a plain installable site: `display: standalone`, no service
worker, nothing cached by the page itself (`deploy/vercel/vercel.json`
revalidates `index.html` and the manifest on every visit). Installed, it
runs full height: `viewport-fit=cover` with the app padding by the safe
area, the browser's bars in the page's background in light and dark
(`theme-color`; Safari 26 takes the `html` background, which the page
sets per scheme), and iOS's status bar `default` (`black-translucent`
would draw white text over the light page). Why: docs/ARCHITECTURE.md
ADR-012.

## After a deploy

- Check the page with Google's Rich Results Test and the Schema Markup
  Validator, and a link preview (any chat app, or opengraph.xyz).
- In Google Search Console, add the site and submit `sitemap.xml`; ask
  to index the home page and `privacy.html`.

## The images

`static/og.png` and `static/icon-maskable-512.png` are rendered from
`images/og.html` (the app's Home in its tokens) and the app's icons by
`images/render.js` with Playwright:

```sh
node deploy/web/images/render.js
```

Run it again when the icon, the tokens or the words change, and commit
the results.
