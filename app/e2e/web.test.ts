// NSH 0.8.0: its web runner sees nothing on screen in any app's page (0.8.1
// lists no fix for it; on 0.9.0 crates.io's nsh-testing does not build for
// wasm32, fixed in the tag's last commit, after it was published), so
// CI runs these same two checks in Playwright (e2e/web-browser.cjs); this
// file stays for when `nsh test --target web` works again.
//
// DexDrop in a real browser (FR-083, ADR-012): the web build's page sends
// to a device and receives from one over the internet, through the
// device's Iroh relay, from headless Chrome with NSH's test runner:
//
//   cd app
//   nsh test e2e/web.test.ts --target web
//
// The devices are the CLI: `dexdrop receive --yes --invite` accepts and
// prints its invitation; `dexdrop send browser <file>` prints one for a
// browser to take the file. CI starts both, writes their invitations into
// e2e/invitations.ts (the test runner does not pass on its environment),
// then checks what the first received and that the second sent. A browser's file picker cannot be answered on a real platform,
// so the first test sends written text, which goes as a text file all the
// same.
import { expect, open, test } from "nsh/test";
import { fromDevice, invitation } from "./invitations";

// The receiving CLI's name (`--name`).
const device = "CI Desk";

// Each test crosses the internet twice (relay, then the device's answer):
// longer than the runner's 30 s default (run 144: 1m 12s with both
// transfers done).
const internet = 180_000;

test("a browser sends text to a device over the internet", async () => {
  expect(invitation.startsWith("DEXDROP1:")).toBe(true);
  const app = await open("../nsh.json", {
    width: 1100,
    height: 800,
    // Iroh reaches the relay over the browser's WebSockets.
    network: "live",
    clipboard: invitation,
  });
  await app.waitFor("id:web-title");
  await app.press("id:web-send");
  await app.press("id:web-text");
  await app.type("id:web-text-entry", "Hello from a browser");
  await app.press("id:web-add-text");
  // No device yet: the invitation's sheet comes up next, and Paste sends.
  await app.waitFor("id:web-paste");
  await app.press("id:web-paste");
  // The device's answer. The number both screens show (`id:web-sas`) is
  // up only while the device asks: the CLI accepts at once, so it can be
  // gone before a wait sees it (run 145), and CI reads the CLI's log for
  // it instead.
  await app.waitFor("id:web-done", { timeout: 120_000 });
  expect(app.count(`text:Sent 1 file to ${device}`)).toBe(1);
}, internet);

test("a browser receives a file from a device over the internet", async () => {
  expect(fromDevice.startsWith("DEXDROP1:")).toBe(true);
  const app = await open("../nsh.json", {
    width: 1100,
    height: 800,
    network: "live",
    clipboard: fromDevice,
  });
  await app.waitFor("id:web-title");
  await app.press("id:web-receive");
  // The invitation is to send to a browser: Paste receives at once.
  await app.waitFor("id:web-paste");
  await app.press("id:web-paste");
  await app.waitFor("id:web-received", { timeout: 120_000 });
  expect(app.count("text:/^Received 1 file from /")).toBe(1);
  expect(app.count("text:from-the-cli.txt")).toBe(1);
}, internet);
