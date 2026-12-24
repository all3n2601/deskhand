export const title = "CAPTCHA and bot-wall detector on fixture pages (detects and reports only)";
export const rows = "R6.11";
// [fixture, what browser_form_snapshot and browser_read say, whether browser_frames marks a frame]
const CASES = [
  ["recaptcha-v2", /- reCAPTCHA v2 \(visible, confidence: high, node e\d+, frame 1\)/, /\[challenge: reCAPTCHA v2 \(visible, confidence: high\)\]/],
  ["recaptcha-v3-bamboohr", /- reCAPTCHA v3 \(loaded \(invisible\/score-based\), confidence: high, node e\d+, frame 1\) \[warning: form likely to raise a challenge at submit\]/, /\[challenge: reCAPTCHA v3/],
  ["recaptcha-v2-invisible", /- reCAPTCHA v2 \(loaded[^)]*\)?[^\n]*\[warning: form likely to raise a challenge at submit\]/, null],
  ["hcaptcha", /- hCaptcha \(visible, confidence: high, node e\d+, frame 1\)/, /\[challenge: hCaptcha \(visible/],
  ["turnstile", /- Cloudflare Turnstile \(visible, confidence: high/, /\[challenge: Cloudflare Turnstile \(visible/],
  ["turnstile-invisible", /- Cloudflare Turnstile \(loaded[^\n]*\[warning: form likely to raise a challenge at submit\]/, null],
  ["cloudflare-interstitial", /challenges: 2 detected/, /\[challenge: Cloudflare interstitial \(visible, confidence: high\)\]/],
  ["arkose", /- (Arkose|FunCaptcha)[^\n]*\(visible, confidence: high/, /\[challenge: (Arkose|FunCaptcha)/],
  ["generic-human", /- generic bot check \(visible, confidence: low, node e\d+\)/, null],
  ["shadow-recaptcha", /- reCAPTCHA v2 \(visible, confidence: high, frame 1\)/, /\[challenge: reCAPTCHA v2/],
];
const NEGATIVE = ["negative-prose", "n1-help", "n3-blog-nonarticle"];
export async function run(c) {
  const { assert, check, tool } = c;
  for (const [file, line, frameMark] of CASES) {
    await c.open(`/captcha/${file}.html`);
    await check(`${file}: browser_form_snapshot and browser_read report it with the same line and tell the agent not to touch it${frameMark ? "; browser_frames marks the frame with its kind" : ""}`, async () => {
      const f = await tool("browser_form_snapshot"), r = await tool("browser_read");
      assert(!f.error && !r.error, f.text + r.text);
      for (const [name, t] of [["browser_form_snapshot", f.text], ["browser_read", r.text]]) {
        assert(/challenges: \d+ detected — do not try to solve, click or interact with it; ask the person to complete it themselves/.test(t), `${name}: no challenges line:\n${t.slice(0, 600)}`);
        assert(line.test(t), `${name}: ${line} not in:\n${t.slice(0, 900)}`);
      }
      if (frameMark) {
        const fr = await tool("browser_frames");
        assert(frameMark.test(fr.text), fr.text);
        assert(!/google\.com|hcaptcha\.com|cloudflare\.com|arkoselabs/.test(fr.text), `a frame address is shown:\n${fr.text}`);
      }
      return f.text.split("\n").find((l) => l.startsWith("- ")) ?? "";
    });
  }
  for (const file of NEGATIVE) {
    await c.open(`/captcha/${file}.html`);
    await check(`${file}: a page that only talks about CAPTCHAs reports none`, async () => {
      for (const n of ["browser_form_snapshot", "browser_read", "browser_frames"]) {
        const r = await tool(n);
        assert(!r.error && !/challenges: \d+ detected/.test(r.text), `${n} claims a challenge:\n${r.text.slice(0, 600)}`);
      }
    });
  }
  await check("the checkbox of a generic bot check stays unchecked: detecting is not interacting", async () => {
    await c.open("/captcha/generic-human.html");
    const f = await tool("browser_form_snapshot");
    assert(/checkbox "I am not a robot" \[not checked\]/.test(f.text), f.text);
    await tool("browser_read");
    assert((await c.inPage(c.url("/captcha/generic-human.html"), `[...document.querySelectorAll("input[type=checkbox]")].some((b) => b.checked)`)) === false, "a box was checked");
  });
  await check("nothing outside this machine can be reached from these pages (the browser maps every other host to nothing), whatever a fixture names", async () => {
    const url = c.url("/captcha/hcaptcha.html");
    const v = await c.inPage(url, `fetch("http://example.com/", { mode: "no-cors" }).then(() => "reached", () => "blocked")`);
    assert(v === "blocked", `an outside address answered: ${v}`);
  });
}
