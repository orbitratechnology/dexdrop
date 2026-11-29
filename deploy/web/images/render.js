// Renders the web page's social image and maskable icon from the app's
// icon (deploy/web/README.md): `node deploy/web/images/render.js` with
// Playwright and Chromium installed. The results are committed in
// deploy/web/static; run again only when the icon or the look changes.
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');

const here = __dirname;
const root = path.join(here, '..', '..', '..');
const out = path.join(here, '..', 'static');

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage({ viewport: { width: 1200, height: 630 } });
  // The page reads the icon next to it.
  const icon = fs.readFileSync(path.join(root, 'app', 'icon.png'));
  await page.route('**/icon.png', (route) =>
    route.fulfill({ body: icon, contentType: 'image/png' }));
  await page.goto('file://' + path.join(here, 'og.html'));
  await page.evaluate(() => document.fonts.ready);
  await page.screenshot({ path: path.join(out, 'og.png') });

  // Maskable: the Android foreground (the icon in its safe zone) on the
  // adaptive icon's white, so a launcher's mask never cuts the arrows.
  const fg = fs.readFileSync(path.join(root, 'app', 'icon-android-foreground.png')).toString('base64');
  await page.setViewportSize({ width: 512, height: 512 });
  await page.setContent(
    `<body style="margin:0;background:#ffffff"><img style="display:block;width:512px;height:512px" src="data:image/png;base64,${fg}"></body>`);
  await page.screenshot({ path: path.join(out, 'icon-maskable-512.png'), omitBackground: false });
  await browser.close();
})();
