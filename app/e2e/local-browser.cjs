// DexDrop's page served by a device on the local network, with no internet
// (ADR-029), in a real browser, driven by Playwright: the CLI shares
// (`dexdrop share --allow-all --yes <file>`) and this script is the
// computer's browser at its address.
//
//   node app/e2e/local-browser.cjs <url> <shared-file> <file-to-send>
//
// - The page lists the shared file; its Download is the browser's own
//   download, byte-identical.
// - A file chosen in the browser's file picker is sent: "Sent.".
// Elements by test id (`data-testid`), no sleeps.

const fs = require("fs");
const os = require("os");
const path = require("path");

function playwright() {
  for (const name of ["playwright", "playwright-core"]) {
    try {
      return require(name);
    } catch {}
  }
  throw new Error("Playwright is not installed (npm install playwright-core).");
}

const [url, shared, toSend] = process.argv.slice(2);
if (!url?.startsWith("http://") || !shared || !toSend) {
  console.error("usage: local-browser.cjs <url> <shared-file> <file-to-send>");
  process.exit(2);
}
const step = 30_000;

(async () => {
  const chrome = process.env.DEXDROP_CHROME;
  const browser = await playwright().chromium.launch(chrome ? { executablePath: chrome } : {});
  const context = await browser.newContext({
    viewport: { width: 1100, height: 800 },
    acceptDownloads: true,
  });
  const page = await context.newPage();
  page.on("console", (m) => console.log(`  [page ${m.type()}] ${m.text()}`));
  page.on("pageerror", (e) => console.log(`  [page error] ${e.message}`));
  let failed = 0;
  const check = async (name, run) => {
    const started = Date.now();
    try {
      await run();
      console.log(`✓ ${name} (${((Date.now() - started) / 1000).toFixed(1)}s)`);
    } catch (err) {
      failed += 1;
      console.log(`✗ ${name}\n    ${err.message.split("\n")[0]}`);
      const words = await page.innerText("body").catch(() => "");
      console.log(`    on screen: ${JSON.stringify(words.replace(/\s+/g, " ").slice(0, 600))}`);
      if (process.env.DEXDROP_SHOTS) {
        await page
          .screenshot({ path: path.join(process.env.DEXDROP_SHOTS, `local-${name.split(" ")[2]}.png`) })
          .catch(() => {});
      }
    }
  };

  await check("a browser downloads a shared file with no internet", async () => {
    await page.goto(url);
    await page.getByTestId("local-files").waitFor({ timeout: step });
    const [download] = await Promise.all([
      page.waitForEvent("download", { timeout: step }),
      page.getByTestId("local-download-0").click(),
    ]);
    const saved = path.join(os.tmpdir(), `dexdrop-local-${Date.now()}`);
    await download.saveAs(saved);
    if (!fs.readFileSync(saved).equals(fs.readFileSync(shared))) {
      throw new Error("the downloaded file differs from the shared one");
    }
  });

  await check("a browser sends a file with no internet", async () => {
    const [chooser] = await Promise.all([
      page.waitForEvent("filechooser", { timeout: step }),
      page.getByTestId("local-choose").click(),
    ]);
    await chooser.setFiles(toSend);
    await page.getByTestId("local-chosen").waitFor({ timeout: step });
    await page.getByTestId("local-send").click();
    await page
      .getByTestId("local-sending")
      .filter({ hasText: /^Sent\.$/ })
      .waitFor({ timeout: step });
  });

  await browser.close();
  process.exit(failed ? 1 : 0);
})();
