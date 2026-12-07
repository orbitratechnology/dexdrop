// Renders Google Play's listing images (docs/PLAY.md) into
// deploy/play/store/en-US/android/, where `nsh publish android --listing` reads
// them: the feature graphic (1024 × 500, from feature.html, 24-bit PNG)
// and the store icon (512 × 512, 32-bit PNG, a full square: Play rounds
// the corners itself).
// `node deploy/play/render.js` with Playwright and Chromium installed. The
// results are committed; run again only when the icon or the look changes.
// Screenshots come from a phone, not from here (docs/PLAY.md).
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');

const here = __dirname;
const root = path.join(here, '..', '..');
const out = path.join(here, 'store', 'en-US', 'android');

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage({ viewport: { width: 1024, height: 500 } });
  const icon = fs.readFileSync(path.join(root, 'app', 'icon.png'));
  await page.route('**/icon.png', (route) =>
    route.fulfill({ body: icon, contentType: 'image/png' }));
  await page.goto('file://' + path.join(here, 'feature.html'));
  await page.evaluate(() => document.fonts.ready);
  fs.mkdirSync(path.join(out, 'featureGraphic'), { recursive: true });
  await page.screenshot({ path: path.join(out, 'featureGraphic', '1.png'), omitBackground: false });

  // The icon's squircle (app/icon.png, which has a margin of 40 of 1024)
  // on the adaptive icon's white, as Android's launcher shows it, large
  // enough for Play's own rounded mask to leave it whole. Play asks for a
  // 32-bit PNG: Chromium writes an opaque picture without alpha, so the
  // white square's outermost corner pixels are left a little transparent
  // (a 1 px radius), which Play's rounding cuts anyway.
  const squircle = icon.toString('base64');
  await page.setViewportSize({ width: 512, height: 512 });
  await page.setContent(
    `<body style="margin:0;background:transparent"><div style="width:512px;height:512px;background:#ffffff;border-radius:1px;overflow:hidden;display:grid;place-items:center">` +
    `<img style="display:block;width:${Math.round(440 * 1024 / 944)}px;height:${Math.round(440 * 1024 / 944)}px" src="data:image/png;base64,${squircle}"></div></body>`);
  fs.mkdirSync(path.join(out, 'icon'), { recursive: true });
  await page.screenshot({ path: path.join(out, 'icon', '1.png'), omitBackground: true });
  await browser.close();
})();
