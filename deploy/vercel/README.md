# DexDrop's web page on Vercel

`nsh package app --target web` writes a static site (`DexDrop/`); CI's
`dexdrop-web` artifact holds it with this `vercel.json` beside
`index.html`, ready to deploy as it is:

- **Upload:** in Vercel, add a project, choose "Deploy without Git"
  (or `npx vercel deploy --prod` in the folder), framework preset
  **Other**, no build command, output directory the folder itself.
- **From the repository:** set the project's root directory to the
  folder CI produces, or build with NSH in Vercel's build step (it needs
  Rust, the `wasm32-unknown-unknown` target, clang, llvm and the
  wasm-bindgen CLI 0.2.129; CI's "Package web preview" job is the recipe).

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
