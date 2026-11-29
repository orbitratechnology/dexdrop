// The invitations app/e2e/web.test.ts opens, from the devices CI starts
// (`dexdrop receive --yes --invite`, `dexdrop send browser <file>`). CI
// writes them here before `nsh test e2e/web.test.ts --target web`: NSH's
// test runner does not hand its environment to tests. Empty, the tests say
// so rather than run.
export const invitation = "";
export const fromDevice = "";
