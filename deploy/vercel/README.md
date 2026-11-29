# DexDrop's web page on Vercel

Live at https://dexdrop.vercel.app/, the address the apps' links use
(`dexdrop_core::invitation::WEB_PAGE`; another site: `DEXDROP_WEB_URL` at
build time).

`nsh package app --target web` writes a static site (`DexDrop/`); CI's
`dexdrop-web` artifact holds it with this `vercel.json` beside
`index.html`, ready to deploy as it is:

- **Continuous deployment (CI):** the `deploy-web` job uploads the site
  `package-web` built, after its real-browser test passed: `main` to
  production, other branches to a preview, the address in the run's
  summary. It needs one repository secret, `VERCEL_TOKEN` (Vercel ›
  Account Settings › Tokens), and deploys to the project that serves the
  live page, `dexdrop-web` in the team `orbitratechnology-6983s-projects`.
  Repository variables `VERCEL_PROJECT` and `VERCEL_SCOPE` (the team's
  slug) point it elsewhere. The project must exist: CI links to it and
  does not create one.
  Do not import the repository into Vercel: Vercel would try to build it
  on every push, and the site needs Rust, NSH and the wasm-bindgen CLI to
  build (CI's "Package web preview" job is the recipe).
- **By hand:** unzip the artifact and run `npx vercel deploy --prod` in
  the folder (framework preset **Other**, no build command).

CI finishes the site before it is uploaded (`deploy/web/finish.py`,
`deploy/web/README.md`): the description, social cards and structured
data, the app's colors and loading screen, a maskable icon, `robots.txt`
and a sitemap.

What `vercel.json` sets:

- `index.html` and the manifest are revalidated on every visit, so a new
  deploy reaches people at once; every other file has its content's hash
  in its name (or its folder's) and is kept for a year.
- `.wasm` is served as `application/wasm`, which streaming compilation
  needs.
- `no-referrer`: an invitation can sit in the page's address after `#`
  (fragments are never sent, but the page's links should not carry its
  address either).

The page needs HTTPS for the clipboard (Paste) and Web Crypto, which
Vercel gives every deployment. Iroh reaches its relays over WebSockets
from the browser; nothing on Vercel's side is involved.

The `.br` and `.gz` files `nsh package` writes beside each file are left
out of the artifact: Vercel compresses on its own.
