// DexDrop's web page in a real browser, sending to and receiving from a
// device over the internet (FR-083, ADR-012), driven by Playwright.
//
// The same two checks as e2e/web.test.ts, which NSH 0.8.0's
// `nsh test --target web` cannot run: its runner sees nothing on screen in
// any app's page (even `nsh init`'s own, docs/TESTING.md). The page is the
// packaged site, served here; the elements are found by the test ids the
// page gives them (`.test_id("web-paste")` is `data-testid="web-paste"`, Playwright's `getByTestId`).
//
//   node app/e2e/web-browser.cjs <site> <invitation> <from-device>
//
// <site> is `nsh package --target web`'s folder; <invitation> the
// receiving CLI's (`dexdrop receive --yes --invite`), <from-device> the
// sending CLI's (`dexdrop send browser <file>`). DEXDROP_CHROME names the
// browser to run (CI: the runner's Chrome); otherwise Playwright's own.
// No sleeps: each step waits for what should appear.

const fs = require("fs");
const http = require("http");
const path = require("path");

function playwright() {
  for (const name of ["playwright", "playwright-core"]) {
    try {
      return require(name);
    } catch {}
  }
  throw new Error("Playwright is not installed (npm install playwright-core).");
}

const [site, invitation, fromDevice] = process.argv.slice(2);
if (!site || !invitation?.startsWith("DEXDROP1:") || !fromDevice?.startsWith("DEXDROP1:")) {
  console.error("usage: web-browser.cjs <site> <invitation> <from-device>");
  process.exit(2);
}

// The receiving CLI's name (`--name`).
const device = "CI Desk";
// Each check crosses the internet twice (relay, then the device's answer).
const internet = 180_000;
const step = 30_000;

const types = {
  ".html": "text/html",
  ".js": "text/javascript",
  ".wasm": "application/wasm",
  ".css": "text/css",
  ".json": "application/json",
  ".webmanifest": "application/manifest+json",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".ico": "image/x-icon",
  ".bin": "application/octet-stream",
};

/** The packaged site on a local port, as a static host serves it. */
function serve(site) {
  const root = path.resolve(site);
  const server = http.createServer((req, res) => {
    let file = decodeURIComponent(new URL(req.url, "http://x").pathname);
    if (file.endsWith("/")) file += "index.html";
    file = path.join(root, path.normalize(file));
    if (!file.startsWith(root + path.sep)) {
      res.writeHead(403).end();
      return;
    }
    fs.readFile(file, (err, data) => {
      if (err) {
        res.writeHead(404).end();
        return;
      }
      res.writeHead(200, { "content-type": types[path.extname(file)] ?? "application/octet-stream" });
      res.end(data);
    });
  });
  return new Promise((resolve) => server.listen(0, "127.0.0.1", () => resolve(server)));
}

/** The page opened, `clipboard` on the clipboard as a person who copied it. */
async function open(page, url, clipboard) {
  await page.goto(url);
  await page.getByTestId("web-title").waitFor({ timeout: step });
  await page.evaluate((text) => navigator.clipboard.writeText(text), clipboard);
}

/** The browser sends written text to the receiving CLI. */
async function sendsText(page, url) {
  await open(page, url, invitation);
  await page.getByTestId("web-paste").click();
  await page.getByText(`To ${device}`).waitFor({ timeout: step });
  await page.getByTestId("web-text").click();
  const entry = page.getByTestId("web-text-entry");
  await entry.waitFor({ timeout: step });
  // The field itself, or the editable element inside the test id's view.
  const editable = (await entry.evaluate((e) => e.matches("input, textarea, [contenteditable]")))
    ? entry
    : entry.locator("input, textarea, [contenteditable]").first();
  await editable.fill("Hello from a browser");
  await page.getByTestId("web-add-text").click();
  await page.getByText("Hello from a browser.txt").waitFor({ timeout: step });
  await page.getByTestId("web-send").click();
  await page.getByTestId("web-done").waitFor({ timeout: internet });
  await page.getByText(`Sent 1 file to ${device}`).waitFor({ timeout: step });
}

/** The browser takes the sending CLI's file. */
async function receivesFile(page, url) {
  await open(page, url, fromDevice);
  await page.getByTestId("web-paste").click();
  // The sending CLI goes by this machine's name.
  await page.getByText(/^From /).first().waitFor({ timeout: step });
  await page.getByTestId("web-receive").click();
  await page.getByTestId("web-received").waitFor({ timeout: internet });
  await page.getByText(/^Received 1 file from /).waitFor({ timeout: step });
  await page.getByText("from-the-cli.txt").first().waitFor({ timeout: step });
}

(async () => {
  const server = await serve(site);
  const url = `http://127.0.0.1:${server.address().port}/`;
  const chrome = process.env.DEXDROP_CHROME;
  const browser = await playwright().chromium.launch(chrome ? { executablePath: chrome } : {});
  let failed = 0;
  for (const [name, check, shot] of [
    ["a browser sends text to a device over the internet", sendsText, "sends"],
    ["a browser receives a file from a device over the internet", receivesFile, "receives"],
  ]) {
    const context = await browser.newContext({
      viewport: { width: 1100, height: 800 },
      permissions: ["clipboard-read", "clipboard-write"],
      acceptDownloads: true,
    });
    const page = await context.newPage();
    page.on("console", (m) => console.log(`  [page ${m.type()}] ${m.text()}`));
    page.on("pageerror", (e) => console.log(`  [page error] ${e.message}`));
    const started = Date.now();
    try {
      await check(page, url);
      console.log(`✓ ${name} (${((Date.now() - started) / 1000).toFixed(1)}s)`);
    } catch (err) {
      failed += 1;
      console.log(`✗ ${name}\n    ${err.message.split("\n")[0]}`);
      // What the page showed: its words, and a picture where CI keeps them.
      const words = await page.innerText("body").catch(() => "");
      console.log(`    on screen: ${JSON.stringify(words.replace(/\s+/g, " ").slice(0, 600))}`);
      if (process.env.DEXDROP_SHOTS) {
        await page
          .screenshot({ path: path.join(process.env.DEXDROP_SHOTS, `web-${shot}.png`) })
          .catch(() => {});
      }
    }
    await context.close();
  }
  await browser.close();
  server.close();
  process.exit(failed ? 1 : 0);
})();
