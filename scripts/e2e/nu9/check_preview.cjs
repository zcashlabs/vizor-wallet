// Browser regression check for delayed, out-of-order, and failed keyframe requests.
// Usage: node scripts/e2e/nu9/check_preview.cjs http://127.0.0.1:8002/
const assert = require("node:assert/strict");
const { chromium } = require("playwright");

async function check(page) {
  const still = page.locator("#still");
  const status = page.locator("dialog [role=status]");
  const firstCardThumb = page.locator("#flow-01 .thumb").first();
  const thirdCardThumb = page.locator("#flow-03 .thumb").first();
  const target = new URL(await thirdCardThumb.getAttribute("href"), page.url()).href;
  const ready = async () => {
    await still.waitFor({ state: "visible" });
    await still.evaluate(image => image.decode());
    assert.equal(await still.getAttribute("alt"), await page.locator("#frame-title").textContent());
    return still.getAttribute("src");
  };

  await firstCardThumb.click();
  const original = await ready();
  await page.locator("#close").click();

  let release;
  const delay = new Promise(resolve => { release = resolve; });
  await page.route(target, async route => {
    await delay;
    await route.continue();
  }, { times: 1 });
  const started = page.waitForRequest(target);
  await thirdCardThumb.click();
  await started;
  try {
    assert.notEqual(original, target);
    assert.equal(await still.isVisible(), false, "Previous QR must disappear immediately");
    assert.equal(await status.textContent(), "Loading keyframe…");
    assert.equal(await page.locator("#open").getAttribute("href"), target);
    await page.keyboard.press("ArrowRight");
    const next = await ready();
    assert.notEqual(next, target);
    const finished = page.waitForResponse(target);
    release();
    await (await finished).finished();
    assert.equal(await ready(), next);
  } finally {
    release();
  }

  await page.route(target, route => route.abort(), { times: 1 });
  await page.locator("#back").click();
  await status.filter({ hasText: "Could not load" }).waitFor();
  assert.equal(await still.isVisible(), false);
  await page.locator("#forward").click();
  await ready();
  await page.locator("#back").click();
  assert.equal(await ready(), target);
}

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM });
  try {
    const page = await browser.newPage();
    await page.goto(process.argv[2] || "http://127.0.0.1:8002/");
    await check(page);
    console.log("PASS delayed, out-of-order and failed keyframe requests");
  } finally {
    await browser.close();
  }
})().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
