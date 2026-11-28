// DexDrop in a real browser (FR-083, ADR-012): the web build's page sends
// to a device over the internet, through the device's Iroh relay, from
// headless Chrome with NSH's test runner:
//
//   cd app
//   DEXDROP_INVITATION=DEXDROP1:… nsh test e2e/web.test.ts --target web
//
// The device is the CLI (`dexdrop receive --yes --invite`), which accepts
// and prints its invitation; CI starts it, hands its invitation to this
// test, then checks the file it received. A browser's file picker cannot
// be answered on a real platform, so the test sends written text, which
// goes as a text file all the same.
import { expect, open, test } from "nsh/test";
import process from "process";

const invitation = process.env.DEXDROP_INVITATION ?? "";
const device = process.env.DEXDROP_DEVICE ?? "CI Desk";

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
  await app.press("id:web-paste");
  await app.waitFor(`text:To ${device}`);
  await app.press("id:web-text");
  await app.type("id:web-text-entry", "Hello from a browser");
  await app.press("id:web-add-text");
  await app.waitFor("text:Hello from a browser.txt");
  await app.press("id:web-send");
  // The number both screens show, then the device's answer.
  await app.waitFor("id:web-sas", { timeout: 60_000 });
  await app.waitFor("id:web-done", { timeout: 60_000 });
  expect(app.count(`text:Sent 1 file to ${device}`)).toBe(1);
});
